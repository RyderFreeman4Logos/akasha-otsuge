use crate::config::MemoryLimits;
use rustix::fs::{AtFlags, Mode, OFlags, mkdirat, open, openat, unlinkat};
use serde::Serialize;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid owned cgroup")
}

fn file(directory: &File, name: &str, flags: OFlags) -> io::Result<File> {
    Ok(openat(
        directory,
        name,
        flags | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?
    .into())
}

fn text(file: &File) -> io::Result<String> {
    let mut bytes = vec![0; 65537];
    let n = file.read_at(&mut bytes, 0)?;
    if n > 65536 {
        return Err(invalid());
    }
    bytes.truncate(n);
    String::from_utf8(bytes).map_err(|_| invalid())
}

fn number(file: &File) -> io::Result<u64> {
    text(file)?.trim().parse().map_err(|_| invalid())
}

fn ceiling(file: &File) -> io::Result<Option<u64>> {
    let value = text(file)?;
    if value.trim() == "max" {
        Ok(None)
    } else {
        value.trim().parse().map(Some).map_err(|_| invalid())
    }
}

fn membership(pid: u32) -> io::Result<PathBuf> {
    let value = super::read(format!("/proc/{pid}/cgroup")).ok_or_else(invalid)?;
    let mut rows = value.lines().filter_map(|line| line.strip_prefix("0::"));
    let path = Path::new(rows.next().ok_or_else(invalid)?);
    if rows.next().is_some()
        || !path.is_absolute()
        || path
            .components()
            .any(|p| !matches!(p, Component::RootDir | Component::Normal(_)))
    {
        return Err(invalid());
    }
    Ok(Path::new("/sys/fs/cgroup").join(path.strip_prefix("/").map_err(|_| invalid())?))
}

#[derive(Debug)]
struct Group {
    path: PathBuf,
    directory: File,
    current: File,
    peak: Option<File>,
    high: File,
    maximum: File,
    events: File,
}

#[derive(Serialize)]
struct Snapshot {
    path: PathBuf,
    current_bytes: u64,
    peak_bytes: Option<u64>,
    high_bytes: Option<u64>,
    max_bytes: Option<u64>,
    oom_kills: u64,
}

impl Group {
    fn open(path: PathBuf, limit_access: OFlags) -> io::Result<Self> {
        let directory: File = open(
            &path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?
        .into();
        if directory.metadata()?.uid() != rustix::process::geteuid().as_raw()
            || rustix::fs::fstatfs(&directory)?.f_type != 0x63677270
        {
            return Err(invalid());
        }
        let peak = match file(&directory, "memory.peak", OFlags::RDONLY) {
            Ok(file) => Some(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self {
            current: file(&directory, "memory.current", OFlags::RDONLY)?,
            peak,
            high: file(&directory, "memory.high", limit_access)?,
            maximum: file(&directory, "memory.max", limit_access)?,
            events: file(&directory, "memory.events", OFlags::RDONLY)?,
            directory,
            path,
        })
    }

    fn snapshot(&self) -> io::Result<Snapshot> {
        let events = text(&self.events)?;
        let mut kills = events.lines().filter_map(|s| s.strip_prefix("oom_kill "));
        let oom_kills = kills
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        if kills.next().is_some() {
            return Err(invalid());
        }
        Ok(Snapshot {
            path: self.path.clone(),
            current_bytes: number(&self.current)?,
            peak_bytes: self.peak.as_ref().map(number).transpose()?,
            high_bytes: ceiling(&self.high)?,
            max_bytes: ceiling(&self.maximum)?,
            oom_kills,
        })
    }

    fn set(&self, high: u64, maximum: u64) -> io::Result<bool> {
        let old_max = ceiling(&self.maximum)?;
        let raise_max = old_max.is_some_and(|old| maximum > old);
        if raise_max {
            self.maximum
                .write_all_at(maximum.to_string().as_bytes(), 0)?;
        }
        if ceiling(&self.high)? != Some(high) {
            if number(&self.current)? > high {
                return Ok(false);
            }
            self.high.write_all_at(high.to_string().as_bytes(), 0)?;
        }
        if !raise_max && old_max != Some(maximum) {
            if number(&self.current)? > high {
                return Ok(false);
            }
            self.maximum
                .write_all_at(maximum.to_string().as_bytes(), 0)?;
        }
        if ceiling(&self.high)? != Some(high) || ceiling(&self.maximum)? != Some(maximum) {
            return Err(invalid());
        }
        Ok(true)
    }
}

fn wait_membership(pid: u32, ready: impl Fn(&Path) -> io::Result<bool>) -> io::Result<PathBuf> {
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        let path = membership(pid)?;
        if ready(&path)? {
            return Ok(path);
        }
        if Instant::now() >= end {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "delegation readiness timeout",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

async fn manager_call(args: &[&str]) -> io::Result<()> {
    let mut command = tokio::process::Command::new("/usr/bin/busctl");
    command
        .args([
            "--user",
            "--timeout=3",
            "call",
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true);
    let mut child =
        crate::adapter::native::OwnedChild::new(command.spawn()?).map_err(|_| invalid())?;
    let finished = tokio::time::timeout(
        Duration::from_secs(5),
        crate::adapter::native::wait_for_exit(child.child()),
    )
    .await;
    let status = child.reap().wait().await;
    if !matches!(finished, Ok(Ok(()))) || !status.is_some_and(|s| s.success()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "user delegation unavailable",
        ));
    }
    Ok(())
}

#[derive(Debug)]
pub(super) struct Managed {
    unit: String,
    scope: Group,
    total: Group,
    daemon: Group,
    runner: Group,
    effective: Option<MemoryLimits>,
    initial_rss_bytes: u64,
}

impl Managed {
    async fn prepare_scope() -> io::Result<(Self, tokio::process::Child)> {
        let unit = format!(
            "akasha-otsuge-{}-{}.scope",
            std::process::id(),
            crate::ipc::now_ms().map_err(|_| invalid())?
        );
        // Hold the new scope open until its memory controller is ready. EOF releases the
        // marker even if the enrolling daemon exits before moving into the budget.
        let cat = if Path::new("/usr/bin/cat").is_file() {
            "/usr/bin/cat"
        } else {
            "/bin/cat"
        };
        let marker = tokio::process::Command::new(cat)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let marker_pid = marker.id().ok_or_else(invalid)?;
        manager_call(&[
            "StartTransientUnit",
            "ssa(sv)a(sa(sv))",
            &unit,
            "fail",
            "4",
            "PIDs",
            "au",
            "1",
            &marker_pid.to_string(),
            "Delegate",
            "b",
            "true",
            "MemoryAccounting",
            "b",
            "true",
            "CollectMode",
            "s",
            "inactive-or-failed",
            "0",
        ])
        .await?;
        let managed = tokio::task::spawn_blocking(move || {
            let path = wait_membership(marker_pid, |path| {
                Ok(path.file_name().is_some_and(|n| n == unit.as_str()))
            })?;
            let scope = Group::open(path, OFlags::RDONLY)?;
            file(&scope.directory, "cgroup.kill", OFlags::WRONLY)?;
            let initial_rss_bytes = super::read("/proc/self/smaps_rollup")
                .and_then(|s| super::kib(&s, "Rss:"))
                .ok_or_else(invalid)?;
            mkdirat(&scope.directory, "budget", Mode::from_raw_mode(0o700))?;
            let budget_dir = file(
                &scope.directory,
                "budget",
                OFlags::RDONLY | OFlags::DIRECTORY,
            )?;
            mkdirat(&budget_dir, "daemon", Mode::from_raw_mode(0o700))?;
            mkdirat(&budget_dir, "runner", Mode::from_raw_mode(0o700))?;
            let daemon_dir = file(&budget_dir, "daemon", OFlags::RDONLY | OFlags::DIRECTORY)?;
            file(&daemon_dir, "cgroup.procs", OFlags::WRONLY)?
                .write_all_at(marker_pid.to_string().as_bytes(), 0)?;
            for directory in [&scope.directory, &budget_dir] {
                file(directory, "cgroup.subtree_control", OFlags::WRONLY)?
                    .write_all_at(b"+memory", 0)?;
            }
            let total = Group::open(scope.path.join("budget"), OFlags::RDWR)?;
            let daemon = Group::open(total.path.join("daemon"), OFlags::RDWR)?;
            let runner = Group::open(total.path.join("runner"), OFlags::RDWR)?;
            file(&runner.directory, "cgroup.subtree_control", OFlags::WRONLY)?
                .write_all_at(b"+memory", 0)?;
            Ok::<_, io::Error>(Self {
                unit,
                scope,
                total,
                daemon,
                runner,
                effective: None,
                initial_rss_bytes,
            })
        })
        .await
        .map_err(|_| invalid())??;
        Ok((managed, marker))
    }

    pub(super) async fn create() -> io::Result<Option<Self>> {
        let Ok((managed, mut marker)) = Self::prepare_scope().await else {
            return Ok(None);
        };
        let pid = std::process::id();
        // The manager can migrate a daemon started outside its delegated slice. Its reply
        // can be lost after migration, so only observed membership decides ownership.
        let _ = manager_call(&[
            "AttachProcessesToUnit",
            "ssau",
            &managed.unit,
            "/budget/daemon",
            "1",
            &pid.to_string(),
        ])
        .await;
        let target = managed.daemon.path.clone();
        let attached = tokio::task::spawn_blocking(move || {
            wait_membership(pid, |actual| Ok(actual == target))
        })
        .await
        .map_err(|_| invalid())?
        .is_ok();
        drop(marker.stdin.take());
        if tokio::time::timeout(Duration::from_secs(1), marker.wait())
            .await
            .is_err()
        {
            let _ = marker.start_kill();
        }
        drop(marker);
        if attached {
            return Ok(Some(managed));
        }
        // With the marker gone, collection proves a delayed request can no longer
        // migrate the process. An unresolved move must not start an unmanaged daemon.
        tokio::task::spawn_blocking(move || {
            let observed = wait_membership(pid, |actual| {
                Ok(actual == managed.daemon.path
                    || (!actual.starts_with(&managed.scope.path)
                        && !managed.scope.path.try_exists()?))
            })?;
            Ok((observed == managed.daemon.path).then_some(managed))
        })
        .await
        .map_err(|_| invalid())?
    }

    fn values(&self, limits: MemoryLimits) -> [(&Group, u64, u64); 3] {
        let target = u64::from(limits.daemon_memory_target_mib) * 1024 * 1024;
        let peak = u64::from(limits.daemon_peak_limit_mib) * 1024 * 1024;
        let total = u64::from(limits.service_total_budget_mib) * 1024 * 1024;
        [
            (&self.daemon, target, peak),
            (&self.runner, total - peak, total - peak),
            (&self.total, total, total),
        ]
    }

    pub(super) fn apply(&mut self, limits: MemoryLimits, drained: bool) -> io::Result<()> {
        if !drained {
            for (group, high, maximum) in self.values(limits) {
                if ceiling(&group.high)?.is_none_or(|old| high < old)
                    || ceiling(&group.maximum)?.is_none_or(|old| maximum < old)
                {
                    return Ok(());
                }
            }
        }
        let rss = super::read("/proc/self/smaps_rollup")
            .and_then(|s| super::kib(&s, "Rss:"))
            .ok_or_else(invalid)?;
        if rss >= u64::from(limits.daemon_memory_target_mib) * 1024 * 1024 {
            return Ok(());
        }
        let values = self.values(limits);
        for (group, high, _) in &values {
            if number(&group.current)? > *high {
                return Ok(());
            }
        }
        // Root capacity rises before children; decreases follow their readbacks.
        let total = u64::from(limits.service_total_budget_mib) * 1024 * 1024;
        if ceiling(&self.total.maximum)?.is_some_and(|old| total > old)
            && !self.total.set(total, total)?
        {
            return Ok(());
        }
        for (group, high, maximum) in values {
            if !group.set(high, maximum)? {
                return Ok(());
            }
        }
        self.effective = Some(limits);
        Ok(())
    }

    pub(super) fn runner(&self, id: u64) -> io::Result<Run> {
        let name = format!("run-{id:016x}");
        let parent = self.runner.directory.try_clone()?;
        mkdirat(&parent, name.as_str(), Mode::from_raw_mode(0o700))?;
        let path = self.runner.path.join(&name);
        let result = (|| {
            let group = Group::open(path, OFlags::RDONLY)?;
            let events = file(&group.directory, "cgroup.events", OFlags::RDONLY)?;
            let kill = file(&group.directory, "cgroup.kill", OFlags::WRONLY)?;
            Ok(Run {
                group,
                parent: parent.try_clone()?,
                name: name.clone(),
                events,
                kill,
            })
        })();
        if result.is_err() {
            let _ = unlinkat(&parent, name.as_str(), AtFlags::REMOVEDIR);
        }
        result
    }

    pub(super) fn status(&self, requested: MemoryLimits) -> io::Result<Value> {
        let daemon = self.daemon.snapshot()?;
        let runner = self.runner.snapshot()?;
        let total = self.total.snapshot()?;
        let scope = self.scope.snapshot()?;
        let enforced = self.effective.is_some_and(|limits| self.matches(limits));
        Ok(
            json!({"available":true,"complete":true,"unit":self.unit,"path":self.scope.path,"systemd_scope":scope,
            "daemon_group":daemon,"runner_group":runner,"service_total":total,
            "initial_rss_bytes":self.initial_rss_bytes,"preexisting_charges_migrated":false,
            "effective":self.effective.filter(|_|enforced),"pending":self.effective!=Some(requested)||!enforced,
            "enforced":enforced}),
        )
    }

    fn matches(&self, limits: MemoryLimits) -> bool {
        self.effective == Some(limits) && {
            self.values(limits).iter().all(|(group, high, maximum)| {
                ceiling(&group.high).ok() == Some(Some(*high))
                    && ceiling(&group.maximum).ok() == Some(Some(*maximum))
            })
        }
    }
}

#[derive(Debug)]
pub(super) struct Run {
    group: Group,
    parent: File,
    name: String,
    events: File,
    kill: File,
}

impl Run {
    pub(super) fn command(&self, command: Command) -> io::Result<Command> {
        let owner = std::process::id();
        let start = super::identity(owner).ok_or_else(invalid)?.start;
        // Called before each adapter applies its environment, directory and stdio.
        let mut wrapped = Command::new("/proc/self/exe");
        wrapped
            .args([
                OsString::from("__native-runner"),
                OsString::from("--cgroup-exec"),
                owner.to_string().into(),
                start.to_string().into(),
                self.group.path.as_os_str().to_owned(),
            ])
            .arg(command.get_program())
            .args(command.get_args());
        Ok(wrapped)
    }

    pub(super) fn empty(&self) -> io::Result<bool> {
        let events = text(&self.events)?;
        match events.lines().find_map(|s| s.strip_prefix("populated ")) {
            Some("0") => Ok(true),
            Some("1") => Ok(false),
            _ => Err(invalid()),
        }
    }

    pub(super) fn kill(&self) -> io::Result<()> {
        self.kill.write_all_at(b"1", 0)
    }

    pub(super) fn peak(&self) -> Option<u64> {
        self.group.peak.as_ref().and_then(|file| number(file).ok())
    }

    pub(super) fn remove(&self) -> io::Result<()> {
        Ok(unlinkat(
            &self.parent,
            self.name.as_str(),
            AtFlags::REMOVEDIR,
        )?)
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        // Also reclaim a still-empty leaf if reservation preparation was cancelled.
        if self.empty().unwrap_or(false) {
            let _ = self.remove();
        }
    }
}

pub(super) fn exec(args: &[OsString]) -> io::Result<u8> {
    if args.len() < 4 {
        return Err(invalid());
    }
    let owner: u32 = args[0]
        .to_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(invalid)?;
    let start: u64 = args[1]
        .to_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(invalid)?;
    if super::identity(owner).is_none_or(|id| id.start != start || id.zombie)
        || super::identity(std::process::id()).is_none_or(|id| id.parent != owner)
    {
        return Err(invalid());
    }
    let daemon = membership(owner)?;
    let path = Path::new(&args[2]);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("run-"))
        .ok_or_else(invalid)?;
    if daemon.file_name().is_none_or(|s| s != "daemon")
        || name.len() != 16
        || !name.bytes().all(|c| c.is_ascii_hexdigit())
        || path.parent()
            != Some(
                daemon
                    .parent()
                    .ok_or_else(invalid)?
                    .join("runner")
                    .as_path(),
            )
    {
        return Err(invalid());
    }
    let group = Group::open(path.to_owned(), OFlags::RDONLY)?;
    file(&group.directory, "cgroup.procs", OFlags::WRONLY)?.write_all_at(b"0", 0)?;
    if membership(std::process::id())? != path {
        return Err(invalid());
    }
    Err(Command::new(&args[3]).args(&args[4..]).exec())
}

#[derive(Debug, Default)]
pub(super) struct Kernel {
    pub(super) managed: Option<Managed>,
    pub(super) error: Option<&'static str>,
}

impl Kernel {
    pub(super) fn ready(&self, requested: MemoryLimits) -> bool {
        self.managed
            .as_ref()
            .is_none_or(|managed| self.error.is_none() && managed.matches(requested))
    }

    pub(super) fn status(&self, requested: MemoryLimits) -> Value {
        match &self.managed {
            Some(managed) => match managed.status(requested) {
                Ok(mut status) => {
                    status["error"] = json!(self.error);
                    status
                }
                Err(_) => {
                    json!({"available":true,"complete":false,"enforced":false,"error":"CGROUP_MEASUREMENT_UNAVAILABLE"})
                }
            },
            None => {
                json!({"available":false,"complete":false,"enforced":false,"error":self.error.unwrap_or("CGROUP_UNAVAILABLE")})
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counter(n: u64) -> File {
        let field: File =
            rustix::fs::memfd_create(c"scope-limit-test", rustix::fs::MemfdFlags::CLOEXEC)
                .unwrap()
                .into();
        field.write_all_at(n.to_string().as_bytes(), 0).unwrap();
        field
    }

    #[test]
    fn child_with_new_charges_defers_lower_limits() {
        let group = Group {
            path: PathBuf::new(),
            directory: counter(0),
            current: counter(8500),
            peak: None,
            high: counter(9000),
            maximum: counter(9900),
            events: counter(0),
        };
        assert!(!group.set(8000, 9000).unwrap());
        assert_eq!(ceiling(&group.high).unwrap(), Some(9000));
        assert_eq!(ceiling(&group.maximum).unwrap(), Some(9900));
        group.current.write_all_at(b"7000", 0).unwrap();
        assert!(group.set(8000, 9000).unwrap());
        assert_eq!(ceiling(&group.high).unwrap(), Some(8000));
        assert_eq!(ceiling(&group.maximum).unwrap(), Some(9000));
    }
}
