"""Hermes native Caller integration; runtime identity never comes from model arguments."""

from contextlib import redirect_stderr, redirect_stdout
import json
import logging
import math
import os
from pathlib import Path
import re
import socket
import struct
import stat
import sys
import threading
import time
import uuid

from hermes_constants import get_hermes_home

LOG = logging.getLogger('akasha_otsuge.hermes')
DEFAULTS = {}


class BridgeError(Exception):
    pass


def _exchange(ctx, event, *, runner=False):
    path = ctx.get_config('socket', DEFAULTS.get('socket', ''))
    token = os.environ.get('AKASHA_HERMES_RUN_TOKEN', '')
    if runner:
        name = os.environ.get('AKASHA_HERMES_RUN_SOCKET', '')
        if not re.fullmatch(r'akasha-[a-f0-9]{64}', name) or not re.fullmatch(r'[a-f0-9]{64}', token):
            raise BridgeError('CONFIG_INVALID')
        path = '\0' + name
    if not runner and (not isinstance(path, str) or not Path(path).is_absolute()):
        raise BridgeError('CONFIG_INVALID')
    run_deadline = None
    if runner:
        raw = os.environ.get('AKASHA_RUN_DEADLINE_MS', '')
        if not re.fullmatch(r'[0-9]{1,20}', raw):
            raise BridgeError('CONFIG_INVALID')
        seconds = int(raw) / 1000 - time.time()
        if seconds <= 0:
            raise BridgeError('RUNNER_TIMEOUT')
        if seconds > threading.TIMEOUT_MAX:
            raise BridgeError('CONFIG_INVALID')
        run_deadline = time.monotonic() + seconds
    deadline = min(time.monotonic() + 10, run_deadline) if runner else time.monotonic() + 10
    processing = False
    request_id = uuid.uuid4().hex
    request = {'protocol_version': 1, 'request_id': request_id,
               'command': {'op': 'hermes', 'event': event}}
    if runner:
        request['command'] = {'op': 'hermes_context', 'token': token, 'event': event}
    with socket.socket(socket.AF_UNIX) as client:
        def remaining():
            seconds = deadline - time.monotonic()
            if seconds <= 0:
                raise BridgeError('RUNNER_TIMEOUT' if runner and processing else 'IPC_TIMEOUT')
            client.settimeout(seconds)

        def exact(size):
            data = bytearray()
            while len(data) < size:
                remaining()
                part = client.recv(size - len(data))
                if not part:
                    raise BridgeError('PROTOCOL_ERROR')
                data.extend(part)
            return data

        def read():
            size = struct.unpack('!I', exact(4))[0]
            if not 0 < size <= 2097152:
                raise BridgeError('MESSAGE_TOO_LARGE')
            value = json.loads(exact(size))
            if not isinstance(value, dict):
                raise BridgeError('PROTOCOL_ERROR')
            return value

        try:
            remaining()
            client.connect(path)
            peer = struct.unpack('3i', client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            if peer[1] != os.geteuid():
                raise BridgeError('PEER_DENIED')
            # A preceding delegated callback can delay the broker's greeting.
            if runner:
                deadline = run_deadline
                processing = True
            greeting = read()
            if greeting.get('protocol_version') != 1 or greeting.get('max_message_bytes') != 2097152:
                raise BridgeError('PROTOCOL_VERSION')
            if 'error' in greeting:
                raise BridgeError('RESOURCE_BUSY')
            encoded = json.dumps(request).encode()
            if len(encoded) > 16384:
                raise BridgeError('MESSAGE_TOO_LARGE')
            remaining()
            client.sendall(struct.pack('!I', len(encoded)) + encoded)
            reply = read()
            if (reply.get('schema_version') != 1 or reply.get('sequence') != 1
                    or reply.get('request_id') != request_id):
                raise BridgeError('PROTOCOL_ERROR')
            if 'error' in reply:
                error = reply['error']
                code = error.get('code') if isinstance(error, dict) else None
                raise BridgeError(code if isinstance(code, str) and re.fullmatch(r'[A-Z0-9_]{1,64}', code)
                                  else 'PROTOCOL_ERROR')
            if not isinstance(reply.get('data'), dict):
                raise BridgeError('PROTOCOL_ERROR')
            return reply['data']
        except TimeoutError:
            raise BridgeError('RUNNER_TIMEOUT' if runner and processing else 'IPC_TIMEOUT') from None
        except OSError:
            raise BridgeError('DAEMON_UNAVAILABLE') from None
        except (ValueError, UnicodeError):
            raise BridgeError('PROTOCOL_ERROR') from None


def _key(args, session_id, task_id, tool_name):
    fields = {'akasha_consult': {'hint'}, 'akasha_decision': {'action','project','query','grill_invocation','question_id','role','reason','memory_id','revision','claim','qualifiers','grill_group'}}
    if (not isinstance(args, dict) or set(args) - fields.get(tool_name,set())
            or (args.get('hint') is not None
                and (not isinstance(args['hint'], str) or len(args['hint']) > 512))):
        raise BridgeError('INVALID_ARGUMENT')
    if not all(_identifier(s) for s in (session_id, task_id)):
        raise BridgeError('CALLER_AMBIGUOUS')
    return (str(get_hermes_home().resolve()), session_id, task_id, tool_name,
            json.dumps(args, sort_keys=True, separators=(',', ':')))


def _identifier(value):
    return isinstance(value, str) and re.fullmatch(r'[A-Za-z0-9_./:+-]{1,512}', value)


def _event(ctx, op):
    return {'op': op, 'binary': ctx.get_config('hermes_binary', DEFAULTS.get('hermes_binary', 'hermes')),
            'home': str(get_hermes_home().absolute())}


def _run_native(ctx, names, args):
    """Bridge a public plugin CLI command to the native executor in this owned process."""
    from hermes_cli.auth import AuthError
    output, agent = sys.stdout, None
    result = {'type': 'result', 'session_id': '', 'exit_code': 1, 'error': 'RUNNER_FAILED'}
    started = time.monotonic()
    print(json.dumps({'type': 'system', 'subtype': 'init'}), file=output, flush=True)

    def report_usage(*_args, **_kwargs):
        tokens = {'input': getattr(agent, 'session_prompt_tokens', None),
                  'output': getattr(agent, 'session_output_tokens', None)}
        if any(type(n) is not int or not 0 <= n <= 2**64 - 1 for n in tokens.values()):
            raise BridgeError('PROTOCOL_INVALID')
        if _exchange(ctx, {'op':'usage', 'input_tokens':tokens['input'],
                          'output_tokens':tokens['output']}, runner=True) != {'accepted':True}:
            raise BridgeError('PROTOCOL_INVALID')
        return tokens

    try:
        with open(os.devnull, 'w') as quiet, redirect_stdout(quiet), redirect_stderr(quiet):
            from hermes_cli.config import load_config_readonly, split_model_config_default
            from hermes_cli.fallback_config import get_fallback_chain
            from hermes_cli.runtime_provider import resolve_runtime_with_fallback
            from hermes_constants import resolve_reasoning_config
            from run_agent import AIAgent

            if not math.isfinite(args.budget) or args.budget <= 0:
                raise BridgeError('INVALID_ARGUMENT')
            fd = os.open(args.request, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
            with os.fdopen(fd, 'r') as request:
                meta = os.fstat(request.fileno())
                if (not stat.S_ISREG(meta.st_mode) or meta.st_uid != os.geteuid()
                        or stat.S_IMODE(meta.st_mode) != 0o600 or meta.st_nlink != 1
                        or meta.st_size > 131072):
                    raise BridgeError('INVALID_ARGUMENT')
                prompt = request.read(131073)
            if not prompt.strip() or len(prompt.encode()) > 131072:
                raise BridgeError('INVALID_ARGUMENT')
            cfg = load_config_readonly()
            selected = os.environ.get('AKASHA_EXECUTOR_MODEL')
            if selected:
                route = json.loads(selected)
                if route.get('kind') != 'text' or not route.get('model') or not route.get('endpoint'):
                    raise BridgeError('CONFIG_INVALID')
                model = route['model']
                key = os.environ.get('AKASHA_EXECUTOR_KEY')
                if not key:
                    raise BridgeError('AUTH_REQUIRED')
                runtime = {'model':model, 'api_key':key, 'base_url':route['endpoint'],
                           'provider':'custom', 'requested_provider':'custom', 'api_mode':'chat_completions'}
                fallback_chain = None
            else:
                choice = cfg.get('model') or {}
                raw = choice.get('default') or choice.get('model') if isinstance(choice, dict) else choice
                model, provider = split_model_config_default(raw)
                if not model:
                    raise BridgeError('CONFIG_INVALID')
                provider = provider or (choice.get('provider') if isinstance(choice, dict) else None)
                runtime, fallback = resolve_runtime_with_fallback(cfg, requested=provider, target_model=model)
                if fallback is not None:
                    model = fallback['model']
                fallback_chain = get_fallback_chain(cfg) or None
            remaining = args.budget - (time.monotonic() - started)
            if remaining <= 0:
                raise BridgeError('RUNNER_TIMEOUT')
            agent = AIAgent(
                **{key: runtime.get(key) for key in ('api_key', 'base_url', 'provider',
                    'requested_provider', 'api_mode', 'credential_pool', 'request_overrides')},
                model=model, fallback_model=fallback_chain,
                **({'max_iterations':args.max_iterations} if getattr(args, 'max_iterations', None) is not None else {}),
                reasoning_config=resolve_reasoning_config(cfg, model),
                enabled_toolsets=['akasha_context'], quiet_mode=True, platform='cli',
                skip_context_files=True, skip_memory=True, skip_background_review=True,
                load_soul_identity=False, prefill_messages=[], checkpoints_enabled=False,
                cwd=str(Path.cwd()), run_budget_seconds=remaining,
                step_callback=report_usage, tool_start_callback=report_usage)
            if agent.valid_tool_names != names:
                raise BridgeError('ADAPTER_UNSUPPORTED')
            if _exchange(ctx, {'op': 'ready', 'home': str(get_hermes_home().resolve()),
                               'tools': sorted(names)}, runner=True) != {'ready': True}:
                raise BridgeError('PROTOCOL_INVALID')
            answer = agent.run_conversation(prompt)
            if (answer.get('failed') or answer.get('interrupted') or answer.get('partial')
                    or answer.get('completed') is False
                    or not isinstance(answer.get('final_response'), str)
                    or not answer['final_response'].strip()):
                raise BridgeError('RUNNER_FAILED')
            result = {'type': 'result', 'session_id': agent.session_id, 'exit_code': 0,
                      'text': answer['final_response'], 'tokens': report_usage()}
    except BridgeError as error:
        result['error'] = str(error)
    except AuthError as error:
        result['error'] = 'AUTH_REQUIRED' if error.relogin_required else 'RUNNER_FAILED'
        if isinstance(error.code, str) and re.fullmatch(r'[A-Za-z0-9_]{1,64}', error.code):
            result['source_code'] = error.code
    except Exception:
        pass  # Native exception text can contain credentials or provider payloads.
    finally:
        if agent is not None:
            try:
                with open(os.devnull, 'w') as quiet, redirect_stdout(quiet), redirect_stderr(quiet):
                    agent.close()
            except Exception:
                result = {'type': 'result', 'session_id': '', 'exit_code': 1, 'error': 'RUNNER_FAILED'}
    print(json.dumps(result, ensure_ascii=True), file=output, flush=True)
    raise SystemExit(result['exit_code'])


def _register_runner(ctx):
    schemas = {
        'context_describe': ({}, []),
        'context_list': ({'cursor': {'type': ['string', 'null']},
                  'limit': {'type': 'integer', 'minimum': 1, 'maximum': 16}}, ['limit']),
        'context_read': ({'handle': {'type': 'string'}, 'start': {'type': 'integer', 'minimum': 0},
                  'max_bytes': {'type': 'integer', 'minimum': 1, 'maximum': 16384}},
                 ['handle', 'start', 'max_bytes']),
        'context_search': ({'cursor': {'type': ['string', 'null']},
                    'query': {'type': 'string', 'minLength': 1, 'maxLength': 512,
                              'description': 'Include at least one non-whitespace character.'},
                    'limit': {'type': 'integer', 'minimum': 1, 'maximum': 16}}, ['query', 'limit']),
        'memory_search': ({'query': {'type': 'string', 'maxLength': 512},
                           'proposals': {'type': 'boolean', 'description': 'Search tentative proposals supported by originals already read.'},
                           'cursor': {'type': ['string', 'null']}}, ['query']),
        'memory_get': ({'memory_id': {'type': 'string'}, 'revision': {'type': 'integer', 'minimum': 1}}, ['memory_id', 'revision']),
        'code_search': ({'paths': {'type': 'array', 'items': {'type': 'string'}, 'minItems': 1, 'maxItems': 16}, 'query': {'type': 'string', 'maxLength': 512}}, ['paths', 'query']),
        'code_read': ({'path': {'type': 'string'}, 'start': {'type': 'integer', 'minimum': 0}, 'max_bytes': {'type': 'integer', 'minimum': 1, 'maximum': 16384}}, ['path', 'start', 'max_bytes']),
        'delegate': ({'hint': {'type': 'string', 'maxLength': 512}}, ['hint']),
    }
    names = set(schemas)

    def before(tool_name='', **_):
        if tool_name not in names:
            return {'action': 'block', 'message': 'TOOL_DENIED'}
        return None

    def handler(op):
        def call(args, **_):
            try:
                if not isinstance(args, dict) or 'operation' in args:
                    raise BridgeError('INVALID_ARGUMENT')
                return json.dumps(_exchange(ctx, {'op': 'context',
                    'request': dict(args, operation=op)}, runner=True))
            except BridgeError as error:
                return json.dumps({'error': {'code': str(error)}})
        return call

    for name, (properties, required) in schemas.items():
        op = name.removeprefix('context_')
        if ctx.register_tool(name=name, toolset='akasha_context', handler=handler(op),
                schema={'name': name, 'description': op + ' the authorized caller context',
                        'parameters': {'type': 'object', 'properties': properties,
                                       'required': required, 'additionalProperties': False}}) is None:
            raise RuntimeError('TOOL_REGISTRATION_CONFLICT')
    ctx.register_hook('pre_tool_call', before)
    def setup(parser):
        parser.add_argument('--request', required=True)
        parser.add_argument('--budget', required=True, type=float)
        parser.add_argument('--max-iterations', type=int)
    ctx.register_cli_command(name='akasha-runner', help='Run a scoped Akasha worker.',
                             setup_fn=setup, handler_fn=lambda args: _run_native(ctx, names, args))


def register(ctx):
    if 'AKASHA_HERMES_RUN_SOCKET' in os.environ or 'AKASHA_HERMES_RUN_TOKEN' in os.environ:
        return _register_runner(ctx)
    pending = {}
    lock = threading.Lock()

    def before(tool_name='', args=None, session_id='', task_id='', turn_id='', tool_call_id='', **_):
        if tool_name not in ('akasha_consult', 'akasha_current_turn', 'akasha_decision'):
            return None
        key, entry = None, None
        try:
            key = _key(args, session_id, task_id, tool_name)
            if not all(_identifier(s) for s in (turn_id, tool_call_id)):
                raise BridgeError('CALLER_AMBIGUOUS')
            with lock:
                # Native tool handlers receive session/task but no turn/call ID.
                if key in pending:
                    pending[key] = None
                    raise BridgeError('CALLER_AMBIGUOUS')
                if len(pending) >= 128:
                    raise BridgeError('RESOURCE_BUSY')
                entry = {'event': None}
                pending[key] = entry
            event = _event(ctx, 'bind' if tool_name == 'akasha_consult' else tool_name.removeprefix('akasha_'))
            if tool_name == 'akasha_decision':
                event['action'] = dict(args)
            event['call'] = {'session_id': session_id, 'task_id': task_id, 'turn_id': turn_id,
                             'tool_call_id': tool_call_id, 'profile_home': key[0],
                             'cwd': ctx.session_cwd()}
            if tool_name == 'akasha_consult':
                _exchange(ctx, event)
                event = dict(event, op='consult', args=dict(args))
            with lock:
                if pending.get(key) is not entry:
                    raise BridgeError('CALLER_AMBIGUOUS')
                entry['event'] = event
        except BridgeError as error:
            with lock:
                if entry is not None and pending.get(key) is entry:
                    del pending[key]
            return {'action': 'block', 'message': str(error)}
        return None

    def consume(tool_name, args, session_id='', task_id='', **_):
        try:
            key = _key(args, session_id, task_id, tool_name)
            with lock:
                if key not in pending:
                    raise BridgeError('BINDING_UNAVAILABLE')
                if pending[key] is None:
                    raise BridgeError('CALLER_AMBIGUOUS')
                entry = pending.pop(key)
            if entry['event'] is None:
                raise BridgeError('BINDING_UNAVAILABLE')
            result = {'schema_version': 1, 'data': _exchange(ctx, entry['event'])}
        except BridgeError as error:
            result = {'schema_version': 1, 'error': {'code': str(error)}}
        return json.dumps(result)

    def sync(session_id='', **_):
        status = {'session_id': session_id}
        try:
            if not _identifier(session_id):
                raise BridgeError('CALLER_AMBIGUOUS')
            event = _event(ctx, 'sync')
            event['session_id'] = session_id
            job = _exchange(ctx, event)
            if not isinstance(job.get('id'), str) or not isinstance(job.get('state'), str):
                raise BridgeError('PROTOCOL_ERROR')
            status.update(job_id=job['id'], state=job['state'])
        except BridgeError as error:
            status['error'] = str(error)
            LOG.warning('Background capture: %s', error)
        try:
            ctx.state.set('capture', status)
        except (OSError, RuntimeError, ValueError):
            LOG.warning('Background capture status: STATE_UNAVAILABLE')

    def end(session_id='', **kwargs):
        home = str(get_hermes_home().resolve())
        with lock:
            for key in list(pending):
                if key[:2] == (home, session_id):
                    del pending[key]
        sync(session_id=session_id, **kwargs)

    from functools import partial
    decision = ctx.register_tool(name='akasha_decision',toolset='akasha',
                      handler=partial(consume,'akasha_decision'),
                      schema={'name':'akasha_decision','description':'Call directly without current_turn. Use recall with project and query. For unattended Grill, call grillme (optional project and query). In this turn use its invocation_id as grill_invocation for answers and choose. Compare answers, then choose with question_id, role and reason. Use correct with a full claim and either memory_id plus revision or a complete grill_group. In qualifiers supply only conditions or assumptions lists to replace.',
                              'parameters':{'type':'object','required':['action'],'properties':{
                                  'action':{'enum':['recall','grillme','answers','choose','correct']},'project':{'type':'string'},'query':{'type':'string'},'memory_id':{'type':'string'},
                                  'grill_invocation':{'type':'string'},'question_id':{'type':'string'},
                                  'role':{'enum':['expert','reviewer']},'reason':{'type':'string'},
                                  'revision':{'type':'integer','minimum':1},'claim':{'type':'string'},
                                  'grill_group':{'type':'object','required':['job_id','question_id','targets'],
                                      'properties':{'job_id':{'type':'string'},'question_id':{'type':'string'},
                                          'targets':{'type':'array','minItems':2,'maxItems':3,'items':{'type':'object',
                                              'required':['role','memory_id','revision','claim'],
                                              'properties':{'role':{'type':'string'},'memory_id':{'type':'string'},
                                                  'revision':{'type':'integer','minimum':1},'claim':{'type':'string'}},
                                              'additionalProperties':False}}},'additionalProperties':False},
                                  'qualifiers':{'type':'object','properties':{
                                      'conditions':{'type':'array','items':{'type':'string'}},
                                      'assumptions':{'type':'array','items':{'type':'string'}}},
                                      'additionalProperties':False}},'additionalProperties':False}})
    current = ctx.register_tool(name='akasha_current_turn', toolset='akasha',
                      handler=partial(consume, 'akasha_current_turn'),
                      schema={'name':'akasha_current_turn', 'description':'Read the original user text and verified source spans for this native turn.',
                              'parameters':{'type':'object','properties':{},'additionalProperties':False}})
    registered = ctx.register_tool(name='akasha_consult', toolset='akasha', handler=partial(consume,'akasha_consult'),
                      schema={'name': 'akasha_consult', 'description': 'Consult saved user context. A pending result contains a durable job_id; retrieve it with akasha-otsuge consult show JOB_ID or cancel with akasha-otsuge job cancel JOB_ID.',
                              'parameters': {'type': 'object', 'properties': {
                                  'hint': {'type': ['string', 'null'], 'maxLength': 512,
                                           'description': 'Short optional intent.'}},
                                  'additionalProperties': False}})
    if decision is None or current is None or registered is None:
        raise RuntimeError('TOOL_REGISTRATION_CONFLICT')
    ctx.register_hook('pre_tool_call', before)
    ctx.register_hook('on_session_start', sync)
    ctx.register_hook('on_session_end', end)
    ctx.register_hook('post_compaction', sync)
