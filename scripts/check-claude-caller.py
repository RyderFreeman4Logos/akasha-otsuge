import datetime, fcntl, hashlib, http.server, json, os, pathlib, pty, re, select, shutil, signal, struct, subprocess, sys, termios, threading, time
from contextlib import ExitStack
from check_daemon_command import installed_fixture

# Uses the real Caller, daemon and Storage with local synthetic SSE.
# Consult is replaced by a Bind probe here; this script does not qualify Runner execution.
# The scratch path must be new. Unconfirmed worker exits retain both fixtures.
REPO=pathlib.Path(__file__).resolve().parents[1]
NATIVE, AKASHA, ROOT = [pathlib.Path(value).resolve() for value in sys.argv[1:]]
assert NATIVE.is_file() and AKASHA.is_file() and not ROOT.exists()
native_version = subprocess.check_output([str(NATIVE), '--version'], text=True, timeout=10).strip()
assert native_version in ('2.1.311 (Claude Code)', '2.1.322 (Claude Code)'), native_version
KEY='akasha-caller-fixture-not-real'
socket_root=pathlib.Path('/tmp')/('akasha-caller-'+str(os.getpid()))
socket=socket_root/'service.sock'
config=ROOT/'akasha.toml'
argv=[str(AKASHA),'--config',str(config),'--socket',str(socket)]

def prepare():
 for name in ['home','config','workspace','plugin/.claude-plugin','plugin/hooks']:(ROOT/name).mkdir(parents=True,exist_ok=True)
 config.write_text('[paths]\ndata_dir='+json.dumps(str(ROOT/'data'))+'\nsocket_path='+json.dumps(str(socket))+'\n[access]\nread_roots=['+json.dumps(str(ROOT))+']\n')
 wrapper=ROOT/'bridge';wrapper.write_text('#!/usr/bin/python3\n'+'''import json,subprocess,sys,pathlib
event=json.load(sys.stdin)
if event.get('hook_event_name')=='SessionStart':
 if event.get('source')=='fork':
  observed={'op':'fork_fields','session':event['session_id'],'fields':sorted(event)}
  with LOG.open('a') as f:f.write(json.dumps({'event':observed})+'\\n')
 print('{}')
 sys.exit(0)
consult_probe=event['op']=='consult'
if consult_probe:event=dict(event['call'],op='bind')
result=subprocess.run(ARGV+['adapter','claude-call'],input=json.dumps(event).encode(),stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=12)
response=json.loads(result.stdout if result.returncode==0 else result.stderr)
record={'event':{k:v for k,v in event.items() if k not in ['registration','parent_registration']},'response':response}
if event['op'] in ['register','register_child'] and response.get('data'):record={'event':record['event'],'registered':True}
with LOG.open('a') as f:f.write(json.dumps(record)+'\\n')
if consult_probe and result.returncode==0:
 print(json.dumps({'data':{'probe':'native caller probe','binding_verified':True,'consult_submitted':False}}))
else:sys.stdout.buffer.write(result.stdout)
sys.stderr.buffer.write(result.stderr);sys.exit(result.returncode)
'''.replace('ARGV',repr(argv)).replace('LOG',"pathlib.Path("+repr(str(ROOT/'bridge.jsonl'))+")"));wrapper.chmod(0o700)
 (ROOT/'plugin/.claude-plugin/plugin.json').write_text('{"name":"akasha-otsuge","version":"0.1.0","description":"Native caller protocol fixture"}')
 (ROOT/'plugin/hooks/hooks.json').write_text(json.dumps({'modules':['./entry.js'], 'hooks':{'SessionStart':[{'matcher':'fork','hooks':[{'type':'command','command':str(wrapper)}]}]}}))
 shutil.copyfile(REPO/'src/adapter/claude/caller.js',ROOT/'plugin/hooks/caller.js')
 (ROOT/'plugin/hooks/config.js').write_text('export const bridge='+json.dumps(str(wrapper))+';\nexport const binary='+json.dumps(str(NATIVE))+';\nexport const args=[];\n')
 (ROOT/'plugin/hooks/entry.js').write_text("import {register as callerRegister} from './caller.js';\nexport function register(on){callerRegister(on);}")
 workspace=str((ROOT/'workspace').resolve())
 (ROOT/'config/.claude.json').write_text(json.dumps({'hasCompletedOnboarding':True,'lastOnboardingVersion':native_version.split()[0],'customApiKeyResponses':{'approved':[KEY[-20:]],'rejected':[]},'projects':{workspace:{'hasTrustDialogAccepted':True}}}))
 return workspace

stage = ''
count = 0
child_called = False
child_result_seen = False
requests = []
errors = []
class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def do_POST(self):
        global count, child_called, child_result_seen
        try:
            size=int(self.headers['Content-Length']);assert 0<size<1024*1024
            request=json.loads(self.rfile.read(size))
            if self.path.startswith('/v1/messages/count_tokens'):
                payload=b'{"input_tokens":20}';self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(payload)));self.end_headers();self.wfile.write(payload);return
            assert self.path.startswith('/v1/messages') and self.headers.get('x-api-key')==KEY
            count+=1;assert count<=8
            title='Write the title in the predominant language' in json.dumps(request['messages'])
            requests.append({'stage':stage,'kind':'title' if title else 'conversation','body':request})
            (ROOT/'requests.json').write_text(json.dumps(requests))
            if stage=='fork':
                history=json.dumps(request['messages'])
                assert 'PRIVATE_CALLER_INPUT start' in history and 'PRIVATE_CALLER_INPUT resume' in history
                assert 'PRIVATE_CALLER_INPUT parent_later' not in history
            if stage=='parent_later':
                assert 'PRIVATE_CALLER_INPUT fork' not in json.dumps(request['messages'])
            if stage=='tui_resume' and not title:
                assert 'PRIVATE_TUI_INPUT' in json.dumps(request['messages']) and 'Observed caller tui' in json.dumps(request['messages'])
            parallel=None
            if stage=='parallel':
                parallel=[name for name in ['A','B'] if 'PRIVATE_PARALLEL_'+name in json.dumps(request['messages'])]
                assert len(parallel)==1,'concurrent native inputs mixed'
            is_child=stage=='child' and any(m.get('role')=='user' and (m.get('content')=='PRIVATE_CHILD_INPUT' or isinstance(m.get('content'),list) and any(b.get('text')=='PRIVATE_CHILD_INPUT' for b in m['content'])) for m in request['messages'])
            spawn=stage=='child' and count==1
            tool=stage not in ['installed','parallel'] and not stage.startswith('tui') and (count==1 or is_child and not child_called)
            if is_child:
                if child_called:
                    assert 'native caller probe' in json.dumps(request['messages']), 'child consult body did not execute'
                    child_result_seen=True
                child_called=True
            block=dict(type='tool_use',id='toolu_'+stage+'_'+str(count),name='Agent' if spawn else 'mcp__akasha-otsuge__consult',input={}) if tool else dict(type='text',text='')
            delta=dict(type='input_json_delta',partial_json=json.dumps({'prompt':'PRIVATE_CHILD_INPUT','description':'child binding check','subagent_type':'general-purpose'} if spawn else {'hint':'probe'})) if tool else dict(type='text_delta',text='Fixture session title' if title else 'Observed caller '+stage)
            if parallel:delta['text']+=' '+parallel[0]
            message=dict(id='msg_'+stage+'_'+str(count),type='message',role='assistant',model=request['model'],content=[],stop_reason=None,stop_sequence=None,usage=dict(input_tokens=20,output_tokens=1))
            events=[dict(type='message_start',message=message),dict(type='content_block_start',index=0,content_block=block),dict(type='content_block_delta',index=0,delta=delta),dict(type='content_block_stop',index=0),dict(type='message_delta',delta=dict(stop_reason='tool_use' if tool else 'end_turn',stop_sequence=None),usage=dict(output_tokens=20)),dict(type='message_stop')]
            payload=''.join('event: '+e['type']+'\ndata: '+json.dumps(e)+'\n\n' for e in events).encode()
            assert request['stream'] is True
            self.send_response(200);self.send_header('Content-Type','text/event-stream');self.send_header('Content-Length',str(len(payload)));self.end_headers();self.wfile.write(payload)
        except Exception as error:
            errors.append(type(error).__name__);self.send_error(400)

def require_exit(stack, name, stop):
 def finish(kind, failure, traceback):
  try:stop()
  except BaseException as error:
   if failure is None:
    error.unconfirmed_worker=name
    raise
   failure.unconfirmed_worker=name
   failure.add_note(f'cannot confirm exit of {name}: {error}')
 stack.push(finish)

def serve():
 server=http.server.HTTPServer(('127.0.0.1',0),Handler)
 require_exit(workers,'HTTP server',server.server_close)
 # shutdown() can block forever on a stalled request.
 server.timeout=.1
 done=threading.Event()
 def run():
  while not done.is_set():server.handle_request()
 thread=threading.Thread(target=run,daemon=True)
 def stop():
  done.set()
  if thread.ident is not None:thread.join(timeout=2)
  if thread.is_alive():raise RuntimeError('HTTP thread still running')
 require_exit(workers,'HTTP thread',stop)
 thread.start()
 return server

def check_group(pid):
 # Helpers may exit just after the session leader. Never signal a reaped PID.
 for _ in range(40):
  try:os.killpg(pid,0)
  except ProcessLookupError:return
  time.sleep(.05)
 raise RuntimeError(f'process group {pid} still running')

def launch_child(args, *, service=False, **kwargs):
 child=subprocess.Popen(args,start_new_session=True,**kwargs)
 def stop():
  if child.poll() is None:
   try:os.killpg(child.pid,signal.SIGKILL)
   except ProcessLookupError:pass
   child.wait(timeout=5)
  check_group(child.pid)
 require_exit(workers,f'process group {child.pid}',stop)
 if service:
  # Run first. Even a successful fallback kill cannot certify a clean shutdown.
  def drain(kind, failure, traceback):
   try:
    status=child.poll()
    if status is not None:raise RuntimeError(f'daemon exited before stop ({status})')
    result=subprocess.run(argv+['daemon','stop'],env=env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=10)
    if result.returncode!=0:raise RuntimeError(f'daemon stop failed ({result.returncode})')
    status=child.wait(timeout=15)
    if status!=0:raise RuntimeError(f'daemon exited abnormally ({status})')
   except BaseException as error:
    if failure is None:raise
    failure.add_note(f'daemon shutdown failed: {error}')
  workers.push(drain)
 return child

def tui(args, expected, followups=()):
 global stage,count
 initial=stage;steps=[];remaining=iter(followups);need_idle=True;offset=0
 pid,master=pty.fork()
 if pid==0:
  try:
   os.chdir(workspace)
   fcntl.ioctl(0,termios.TIOCSWINSZ,struct.pack('HHHH',40,160,0,0))
   os.execve(str(NATIVE),args,dict(env,TERM='xterm-256color'))
  finally:os._exit(127)  # Never unwind the parent's cleanup stack in the fork.
 raw=bytearray();status=None;observed=False;tty=None;end=time.monotonic()+30
 def stop():
  nonlocal status
  for sig in (signal.SIGTERM,signal.SIGKILL):
   if status is not None:break
   ended,candidate=os.waitpid(pid,os.WNOHANG)
   if ended:status=candidate;break
   try:os.killpg(pid,sig)
   except ProcessLookupError:pass
   until=time.monotonic()+5
   while time.monotonic()<until:
    ended,candidate=os.waitpid(pid,os.WNOHANG)
    if ended:status=candidate;break
    time.sleep(.05)
  if status is None:raise RuntimeError(f'TUI {pid} did not exit')
  check_group(pid)
 with ExitStack() as tty_workers:
  require_exit(tty_workers,'PTY master',lambda:os.close(master))
  require_exit(tty_workers,f'TUI {pid}',stop)
  while time.monotonic()<end:
   ready,_,_=select.select([master],[],[],.1)
   if ready:
    try:chunk=os.read(master,65536)
    except OSError:break
    if not chunk:break
    raw.extend(chunk);assert len(raw)<=2*1024*1024
    if tty is None:tty=pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(') ',1)[1].split()[4]
    clean=re.sub(r'\x1b\[[0-?]*[ -/]*[@-~]','',raw[offset:].decode(errors='replace'))
    compact=re.sub(r'\s+','',clean)
    if not observed and count and expected.replace(' ','') in compact and (not need_idle or re.search(r'done\d{1,2}:\d{2}',compact)):
     steps.append({'stage':stage,'requests':count})
     following=next(remaining,None)
     if following:
      stage,command,expected,need_idle=following;count=0;offset=len(raw);end=time.monotonic()+30
      os.write(master,command.encode()+b'\r')
     else:observed=True;os.write(master,b'/exit\r')
   ended,candidate=os.waitpid(pid,os.WNOHANG)
   if ended:status=candidate;break
 assert observed and os.waitstatus_to_exitcode(status)==0 and int(tty or 0)!=0,raw[-4000:].decode(errors='replace')
 return {'stage':initial,'pid':pid,'tty_nr':tty,'requests':sum(s['requests'] for s in steps),'steps':steps,'stdout_sha256':hashlib.sha256(raw).hexdigest()}

with installed_fixture(ROOT), installed_fixture(socket_root), ExitStack() as workers:
 workspace=prepare()
 server=serve()
 env=dict(HOME=str(ROOT/'home'),USER='obj',LOGNAME='obj',PATH='/usr/bin:/bin',LANG='C.UTF-8',CLAUDE_CONFIG_DIR=str(ROOT/'config'),DISABLE_AUTOUPDATER='1',CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC='1',CLAUDE_CODE_DISABLE_CLAUDE_MDS='1',ANTHROPIC_API_KEY=KEY,ANTHROPIC_BASE_URL='http://127.0.0.1:'+str(server.server_port))
 daemon_log=(ROOT/'daemon.log').open('wb')
 require_exit(workers,'daemon log',daemon_log.close)
 checks=[]
 assert not any(shutil.which(host,path=env['PATH']) for host in ['codex','hermes','pi'])
 daemon=launch_child(argv+['daemon','run'],service=True,env=env,stdin=subprocess.DEVNULL,stdout=daemon_log,stderr=subprocess.STDOUT)
 validation=subprocess.run([str(NATIVE),'plugin','validate',str(ROOT/'plugin')],env=env,capture_output=True,timeout=10)
 (ROOT/'plugin-validation.log').write_bytes(validation.stdout+validation.stderr)
 assert validation.returncode==0,('native plugin validation failed', (validation.stdout+validation.stderr)[-2000:].decode(errors='replace'))
 end=time.monotonic()+10
 while not socket.exists():
  assert daemon.poll() is None and time.monotonic()<end,'daemon readiness';time.sleep(.02)
 base=[str(NATIVE),'-p','--output-format','stream-json','--verbose','--tools','ToolSearch,Agent','--strict-mcp-config','--mcp-config','{"mcpServers":{}}','--setting-sources','','--plugin-dir',str(ROOT/'plugin')]
 session='11111111-1111-4111-8111-111111111111'
 fork_session='22222222-2222-4222-8222-222222222222'
 child_session='33333333-3333-4333-8333-333333333333'
 for stage,flags in [('start',['--session-id',session]),('resume',['--resume',session]),
     ('fork',['--resume',session,'--fork-session','--session-id',fork_session]),
     ('parent_later',['--resume',session]),('child',['--session-id',child_session])]:
  count=0;child=launch_child(base+flags,cwd=workspace,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
  stdout,stderr=child.communicate(('PRIVATE_CALLER_INPUT '+stage).encode(),timeout=30)
  (ROOT/(stage+'.stdout')).write_bytes(stdout);(ROOT/(stage+'.stderr')).write_bytes(stderr)
  assert child.returncode==0 and (4<=count<=8 if stage=='child' else count==2),(stage,child.returncode,count)
  if stage=='child': assert child_result_seen,'native child fixture tool did not execute'
  else: assert b'native caller probe' in stdout,{'stage':stage,'native_output':stdout[-4000:].decode(errors='replace'),'native_error':stderr[-1000:].decode(errors='replace')}
  checks.append({'stage':stage,'pid':child.pid,'requests':count,'stdout_sha256':hashlib.sha256(stdout).hexdigest()})
 assert not errors,errors
 records=[json.loads(l) for l in (ROOT/'bridge.jsonl').read_text().splitlines()] if (ROOT/'bridge.jsonl').exists() else []
 fork_events=[r['event'] for r in records if r['event']['op']=='fork_fields']
 assert len(fork_events)==1 and fork_events[0]['session']==fork_session
 bindings=[r for r in records if r['event']['op']=='bind'];assert len(bindings)==5,'native hook did not create all immutable calls'
 for r,expected_session in zip(bindings[:4],[session,session,fork_session,session],strict=True):
  assert 'error' not in r['response'],r['response']
  b=r['response']['data'];assert b['caller']['session']==expected_session and b['caller']['agent']=='main' and b['turn_id'] and b['tool_call_id']
 assert bindings[0]['response']['data']['turn_id']!=bindings[1]['response']['data']['turn_id']
 native_child=bindings[4]['response']['data']
 assert native_child['caller']['session']==child_session and native_child['caller']['agent']!='main'
 assert native_child['proof']['kind']=='registered_child' and native_child['proof']['parent']==child_session
 syncs=[r['response']['data']['id'] for r in records if r['event']['op']=='sync'];assert syncs,'native turn did not submit backfill'
 for job in syncs:
  end=time.monotonic()+15
  while True:
   result=subprocess.run(argv+['job','show',job],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=5);assert result.returncode==0
   data=json.loads(result.stdout)['data']
   if data['state'] not in ['running','queued']:break
   assert time.monotonic()<end;time.sleep(.02)
  assert data['state']=='succeeded' and data['result']['checkpoint']['checkpoint']['pending'] is None,data
 installed=ROOT/'installed plugin';installed_session='44444444-4444-4444-8444-444444444444'
 install=subprocess.run(argv+['adapter','install','claude','--binary',str(NATIVE),'--directory',str(installed)],env=env,capture_output=True,timeout=10)
 assert install.returncode==0,install.stderr
 launch=json.loads(install.stdout)['data']['launch_args']
 validation=subprocess.run([str(NATIVE),'plugin','validate',str(installed)],env=env,capture_output=True,timeout=10)
 assert validation.returncode==0,validation.stdout+validation.stderr
 stage='installed';count=0
 child=launch_child(launch+['-p','--output-format','stream-json','--verbose','--tools','ToolSearch','--strict-mcp-config','--mcp-config','{"mcpServers":{}}','--setting-sources','','--session-id',installed_session],cwd=workspace,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
 stdout,stderr=child.communicate(b'PRIVATE_INSTALLED_PLUGIN_INPUT',timeout=30)
 assert child.returncode==0 and count==1 and b'Observed caller installed' in stdout,(child.returncode,count,stderr)
 parallel_sessions=['66666666-6666-4666-8666-666666666666','77777777-7777-4777-8777-777777777777']
 stage='parallel';count=0;parallel=[]
 for name,identity in zip(['A','B'],parallel_sessions,strict=True):
  child=launch_child(launch+['-p','PRIVATE_PARALLEL_'+name,'--session-id',identity,'--tools','ToolSearch','--strict-mcp-config','--mcp-config','{"mcpServers":{}}','--setting-sources',''],cwd=workspace,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
  parallel.append(child)
 assert all(child.poll() is None for child in parallel),'native sessions did not overlap'
 for name,child in zip(['A','B'],parallel,strict=True):
  output,error=child.communicate(timeout=30)
  assert child.returncode==0 and ('Observed caller parallel '+name).encode() in output,(child.returncode,error)
  checks.append({'stage':'parallel_'+name,'pid':child.pid,'stdout_sha256':hashlib.sha256(output).hexdigest()})
 assert count==2
 stage='tui';count=0;tui_session='55555555-5555-4555-8555-555555555555'
 tui_check=tui(launch+['PRIVATE_TUI_INPUT','--session-id',tui_session,'--tools','ToolSearch','--strict-mcp-config','--mcp-config','{"mcpServers":{}}','--setting-sources',''],'Observed caller tui')
 tui_requests=[r for r in requests if r['stage']=='tui']
 assert sum(r['kind']=='conversation' for r in tui_requests)==1 and sum(r['kind']=='title' for r in tui_requests)<=1
 stage='tui_resume';count=0
 tui_resume=tui(launch+['PRIVATE_TUI_RESUME','--resume',tui_session,'--tools','ToolSearch','--strict-mcp-config','--mcp-config','{"mcpServers":{}}','--setting-sources',''],'Observed caller tui_resume',[
  ('tui_compact','/compact','Compacted',False),
  ('tui_after_compact','PRIVATE_TUI_AFTER_COMPACT','Observed caller tui_after_compact',True)])
 end=time.monotonic()+15
 while True:
  result=subprocess.run(argv+['job','list'],env=env,capture_output=True,timeout=5);assert result.returncode==0
  page=json.loads(result.stdout)['data'];assert page['next'] is None,'fixture exceeds one job page'
  jobs=[j for j in page['items'] if j.get('binding',{}).get('source',{}).get('session') in [installed_session,tui_session,*parallel_sessions]]
  if {j['binding']['source']['session'] for j in jobs}=={installed_session,tui_session,*parallel_sessions} and all(j['state'] not in ['queued','running'] for j in jobs):break
  if time.monotonic()>=end:
   diagnostic=[]
   for job in jobs:
    raw=pathlib.Path(job['path']).read_bytes();rows=[json.loads(row) for row in raw.splitlines()]
    checkpoint=(job.get('result') or {}).get('checkpoint',{}).get('checkpoint',{})
    offset=json.loads(checkpoint.get('cursor') or '{}').get('offset',0)
    diagnostic.append({'state':job['state'],'session':job['binding']['source']['session'],'target':job['binding']['until_event'],'target_in_file':any(r.get('uuid')==job['binding']['until_event'] for r in rows),'pending':checkpoint.get('pending'),'offset':offset,'bytes':len(raw),'next_frame':raw[offset:].splitlines()[0][:2048].decode(errors='replace') if offset<len(raw) else None,'native_types':sorted({r.get('type','') for r in rows})})
   raise AssertionError(diagnostic)
  time.sleep(.02)
 failures=[]
 for job in jobs:
  checkpoint=job['result']['checkpoint']['checkpoint']
  if job['state']!='succeeded' or checkpoint['pending'] is not None:
   offset=json.loads(checkpoint['cursor'])['offset']
   native_rows=pathlib.Path(job['path']).read_bytes().splitlines()
   failures.append({'state':job['state'],'error':job['error'],'next_frame':pathlib.Path(job['path']).read_bytes()[offset:].splitlines()[0][:2048].decode(errors='replace'),'native_types':sorted({json.loads(row).get('type','') for row in native_rows})})
 assert not failures,failures
 traces=[]
 for identity,prompt,answer in [(installed_session,'PRIVATE_INSTALLED_PLUGIN_INPUT','Observed caller installed'),(tui_session,'PRIVATE_TUI_INPUT','Observed caller tui'),(tui_session,'PRIVATE_TUI_RESUME','Observed caller tui_resume'),(tui_session,'PRIVATE_TUI_AFTER_COMPACT','Observed caller tui_after_compact'),*[(identity,'PRIVATE_PARALLEL_'+name,'Observed caller parallel '+name) for name,identity in zip(['A','B'],parallel_sessions,strict=True)]]:
  job=max((j for j in jobs if j['binding']['source']['session']==identity),key=lambda j:json.loads(j['result']['checkpoint']['checkpoint']['cursor'])['offset'])
  cursor=json.loads(job['result']['checkpoint']['checkpoint']['cursor'])
  captured=pathlib.Path(job['path']).read_bytes()[:cursor['offset']]
  assert hashlib.sha256(captured[:4096]).hexdigest()==cursor['prefix_sha256']
  assert hashlib.sha256(captured[-4096:]).hexdigest()==cursor['tail_sha256']
  rows=[json.loads(row) for row in captured.splitlines()]
  assert all(r.get('sessionId',identity)==identity for r in rows),'captured session mismatch'
  if prompt.startswith('PRIVATE_PARALLEL_'):
   assert ('PRIVATE_PARALLEL_'+('B' if prompt.endswith('A') else 'A')).encode() not in captured
  inputs=[r['uuid'] for r in rows if r['type']=='user' and prompt in json.dumps(r.get('message'))]
  outputs=[r['uuid'] for r in rows if r['type']=='assistant' and any(b.get('type')=='text' and b.get('text')==answer for b in r.get('message',{}).get('content',[]))]
  assert len(inputs)==len(outputs)==1,(identity,inputs,outputs)
  if prompt=='PRIVATE_TUI_AFTER_COMPACT':assert any(r.get('subtype')=='compact_boundary' for r in rows),'native compaction boundary missing'
  traces.append({'session':identity,'input_uuid':inputs[0],'output_uuid':outputs[0],'captured_bytes':len(captured),'captured_sha256':hashlib.sha256(captured).hexdigest(),'checkpoint_revision':job['result']['checkpoint']['revision']})
 doctor=subprocess.run(argv+['doctor','--host','claude','--binary',str(NATIVE),'--directory',str(installed)],env=env,capture_output=True,timeout=10)
 assert doctor.returncode==0 and json.loads(doctor.stdout)['installation']['state']=='verified',{'doctor_error':doctor.stderr.decode(),'plugin_files':sorted(str(p.relative_to(installed)) for p in installed.rglob('*'))}
 removal=subprocess.run(argv+['adapter','uninstall','claude','--directory',str(installed)],env=env,capture_output=True,timeout=10)
 assert removal.returncode==0,removal.stderr
 assert json.loads(removal.stdout)['data']['preserved_paths']==['.claude-plugin/types','tsconfig.json']
 assert (installed/'.claude-plugin/types/claude-code/index.d.ts').is_file() and (installed/'tsconfig.json').is_file()
 assert not (installed/'hooks').exists() and not (installed/'.claude-plugin/plugin.json').exists() and not (installed/'akasha-install.json').exists()
 checks.append({'stage':'installed','requests':1,'capture_jobs':sum(j['binding']['source']['session']==installed_session for j in jobs),'stdout_sha256':hashlib.sha256(stdout).hexdigest(),'uninstalled':True})
 tui_check['capture_jobs']=sum(j['binding']['source']['session']==tui_session for j in jobs);checks.append(tui_check)
 checks.append(tui_resume)
 assert not errors,errors
 receipt=json.dumps({'native_sha256':hashlib.sha256(NATIVE.read_bytes()).hexdigest(),'akasha_sha256':hashlib.sha256(AKASHA.read_bytes()).hexdigest(),'native_version':native_version.split()[0],'fork_session_start_fields':fork_events[0]['fields'],'native_bindings':len(bindings),'native_backfill_jobs':len(syncs),'checks':checks,'traces':traces,'authenticated_model_acceptance':False,'consult_execution':'not_exercised_caller_probe_only'})
assert not errors,errors
print(receipt,flush=True)
