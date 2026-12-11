#!/usr/bin/python3
"""Fault-injectable native protocol fixture; not real-host acceptance."""
import hashlib, json, os, pathlib, subprocess, sys, time

if '--version' in sys.argv:
    print('codex-cli 0.164.0')
    raise SystemExit(0)
root = pathlib.Path(__file__).parent
scenario = (root / 'scenario').read_text()
detached = scenario == 'cancel_detached'
if detached:
    scenario = 'cancel'

def read():
    return json.loads(sys.stdin.readline())

def send(value):
    print(json.dumps(value), flush=True)

initialize = read()
assert initialize['method'] == 'initialize'
send({'id': 1, 'result': {'userAgent': 'akasha/0.164.0'}})
send({'method': 'configWarning', 'params': {'summary': 'Ignored legacy config field', 'details': None}})
send({'method': 'account/updated', 'params': {'authMode': 'chatgpt', 'planType': 'test'}})
assert read()['method'] == 'initialized'
assert read()['method'] == 'config/read'
send({'id': 2, 'result': {'config': {'model': 'fixture', 'mcp_servers': {'other.server': {'enabled': True}}}}})
request = read()
assert request['method'] == 'thread/start'
assert request['params']['config']['mcp_servers']['other.server']['enabled'] is False
assert request['params']['sandbox'] == 'read-only'
assert request['params']['approvalPolicy'] == 'never'
assert {t['name'] for t in request['params']['dynamicTools']} == {'code_read', 'code_search', 'context_describe', 'context_list', 'context_read', 'context_search', 'delegate', 'memory_get', 'memory_search'}
assert 'token' not in json.dumps(request)
catalog = next(sys.argv[i+1] for i, arg in enumerate(sys.argv[:-1]) if arg == '-c' and sys.argv[i+1].startswith('model_catalog_json='))
model = json.loads(pathlib.Path(json.loads(catalog.split('=', 1)[1])).read_text())['models'][0]
assert model['apply_patch_tool_type'] is None and model['shell_type'] == 'disabled'
if scenario == 'success' and 'warning' not in initialize['params']['capabilities'].get('optOutNotificationMethods', []):
    send({'method': 'warning', 'params': {'threadId': 'thread', 'message': 'Startup warning'}})
if scenario == 'foreign_warning':
    send({'method': 'warning', 'params': {'threadId': 'other', 'message': 'Unrelated thread'}})
send({'id': 3, 'result': {'thread': {'id': 'thread'}, 'model': 'fixture', 'approvalPolicy': 'never', 'sandbox': {'type': 'readOnly', 'networkAccess': False}}})
turn_request = read()
assert turn_request['method'] == 'turn/start'
hint = json.loads(turn_request['params']['input'][0]['text']).get('hint')
if scenario in ('timeout', 'cancel'):
    child = subprocess.Popen(['/bin/sleep', '30'], start_new_session=detached)
    # Publish readiness only after the PID bytes are complete.
    (root / 'child.pid.tmp').write_text(str(child.pid))
    (root / 'child.pid.tmp').replace(root / 'child.pid')
send({'id': 4, 'result': {'turn': {'id': 'turn'}}})
send({'method': 'item/reasoning/summaryPartAdded', 'params': {'threadId': 'thread', 'turnId': 'turn', 'itemId': 'reason', 'summaryIndex': 0}})
if scenario in ('auth', 'auth_http'):
    info = 'unauthorized' if scenario == 'auth' else {'httpConnectionFailed': {'httpStatusCode': 401}}
    send({'method': 'error', 'params': {'threadId': 'thread', 'turnId': 'turn', 'error': {'message': 'private provider error', 'codexErrorInfo': info}, 'willRetry': False}})
    time.sleep(30)
if scenario == 'request_as_notification':
    send({'id': 11, 'method': 'warning', 'params': {}}); time.sleep(30)
if scenario in ('timeout', 'cancel'):
    time.sleep(30)
if scenario == 'eof_live':
    os.close(1); os.close(2); time.sleep(30)
if scenario == 'no_final': raise SystemExit(0)
if scenario == 'partial':
    sys.stdout.write('{'); sys.stdout.flush(); raise SystemExit(0)
if scenario == 'oversized':
    print('x' * 131073, flush=True); time.sleep(30)
if scenario == 'stderr':
    print('x' * 8193, file=sys.stderr, flush=True); time.sleep(30)

def usage(incoming, outgoing):
    counts = dict(inputTokens=incoming, outputTokens=outgoing, cachedInputTokens=0,
                  reasoningOutputTokens=0, totalTokens=incoming + outgoing)
    send({'method':'thread/tokenUsage/updated', 'params':{'threadId':'thread',
          'turnId':'turn', 'tokenUsage':{'total':counts,'last':counts}}})

usage(200000 if scenario == 'token_budget' else 10, 2)
usage(9 if scenario == 'usage_regression' else 10, 2)
if scenario.startswith('grill'):
    payload = json.loads(request['params']['baseInstructions'].split('\nInput: ', 1)[1])
    stage = payload['stage']
    if scenario == 'grill_denied':
        send({'id':10,'method':'item/tool/call','params':{'threadId':'thread','turnId':'turn',
            'callId':'forbidden-grill-read','tool':'code_read','arguments':{'path':'private.txt','start':0,'max_bytes':1024}}})
        time.sleep(30)
    if scenario == 'grill_wait' and stage['role'] == 'expert':
        (root / 'grill-wait.pid').write_text(str(os.getpid()))
        time.sleep(30)
    with (root / 'grill-runs.jsonl').open('a') as log:
        log.write(json.dumps(dict(payload, pid=os.getpid())) + '\n')
    if stage['role'] == 'interviewer':
        report = dict(schema_version=1, questions=[dict(id='q1', text='Is keyword-only sufficient?', depends_on=[]), dict(id='q2', text='Which deployment follows?', depends_on=['q1'])], answers=[])
    else:
        expert = stage['role'] == 'expert'
        report = dict(schema_version=1, questions=[], answers=[dict(
            question=q['id'], kind='decision', claim=('Use keyword-only.' if expert else 'Keep hybrid search.') + q['id'],
            rationale='A conditional automated proposal.', strongest_opposition='The alternative may handle unseen queries better.',
            conditions=['offline'], assumptions=[], unresolved=['No representative evaluation.'],
            sources=[dict(source=0, start=0, end=len(payload['evidence'][0]['text'].encode()))] if q['id']=='q1' else [], resolved=False)
            for q in payload['questions']])
    if scenario == 'grill_resolved' and stage['role'] != 'interviewer':
        for answer in report['answers']:
            answer.update(claim='Use keyword search for offline reports.', unresolved=[],
                          sources=[dict(source=0, start=0, end=len(payload['evidence'][0]['text'].encode()))],
                          resolved=True)
    output = json.dumps(report)
    send({'method':'turn/completed','params':{'threadId':'thread','turn':{
        'id':'turn','status':'completed','error':None,'items':[{
        'type':'agentMessage','id':'answer','phase':'final_answer','text':output}]}}})
    assert sys.stdin.read() == ''
    raise SystemExit(0)
if scenario.startswith('extraction'):
    instructions = request['params']['baseInstructions']
    assert 'extraction-v1' in instructions
    assert 'candidates' in turn_request['params']['outputSchema']['properties']
    scope = json.loads(instructions.split('Requested scope: ', 1)[1].split('\nEvidence:', 1)[0])
    evidence = json.loads(instructions.split('\nEvidence: ', 1)[1])
    assert evidence[0]['text'] == 'Only if offline, use keyword search.'
    if scenario == 'extraction_denied':
        send({'id':10,'method':'item/tool/call','params':{'threadId':'thread','turnId':'turn',
            'callId':'forbidden-expansion','tool':'code_read',
            'arguments':{'path':'private.txt','start':0,'max_bytes':1024}}})
        time.sleep(30)
    candidate = dict(kind='preference', scope=scope, claim='Use keyword search when offline.',
        rationale='A conditional preference.', conditions=['offline'], assumptions=[],
        sources=[dict(source=0, start=0, end=36)], valid_from_ms=None, valid_until_ms=None)
    output = json.dumps(dict(schema_version=1, candidates=[candidate]))
    send({'method':'turn/completed','params':{'threadId':'thread','turn':{
        'id':'turn','status':'completed','error':None,'items':[{
        'type':'agentMessage','id':'answer','phase':'final_answer','text':output}]}}})
    assert sys.stdin.read() == ''
    raise SystemExit(0)
call = {'id': 10, 'method': 'item/tool/call', 'params': {'threadId': 'thread', 'turnId': 'turn', 'callId': 'call', 'tool': 'context_describe', 'arguments': {}}}
if scenario == 'wrong_thread': call['params']['threadId'] = 'other'
if scenario == 'wrong_turn': call['params']['turnId'] = 'other'
if scenario == 'forged_args': call['params']['arguments']['operation'] = 'read'
if scenario == 'denied_tool': call['params']['tool'] = 'shell_command'
if scenario == 'missing_id': del call['id']
if scenario == 'invalid_id': call['id'] = {'forged': 1}
send(call)
result = read()
assert result['id'] == 10 and result['result']['success'] is True
assert 'invocation_id' in result['result']['contentItems'][0]['text']
seen_sources, seen_memories = [], []
if scenario in ('research', 'code_policy') or scenario.startswith(('delegate_', 'conclusion_', 'editor')):
    call_number = 100
    def tool(name, arguments):
        global call_number
        call_number += 1
        send({'id':call_number,'method':'item/tool/call','params':{
            'threadId':'thread','turnId':'turn','callId':f'research-{call_number}',
            'tool':name,'arguments':arguments}})
        reply = read()
        assert reply['id'] == call_number and reply['result']['success'] is True
        response = json.loads(reply['result']['contentItems'][0]['text'])
        value = response.get('value', {})
        for span in value.get('sources', []) + ([value['source']] if value.get('source') else []) + [v['reference'] for v in value.get('originals', [])]:
            if 'event_id' in span and 'revision' in span and span not in seen_sources:
                seen_sources.append(span)
        if name == 'memory_get' and response.get('kind') != 'error':
            seen_memories.append({'memory_id':arguments['memory_id'],'revision':arguments['revision']})
        (root / 'research-checkpoint.json').write_text(json.dumps({
            'tool':name,'kind':response.get('kind'),'code':value.get('code'),
            'source_code':value.get('source_code'),'keys':list(value),
            'items':[item['memory']['revision']['key']['id'] for item in value.get('items', [])],
            'changed':value.get('changed'),'originals':len(value.get('originals', []))}))
        return response
    if scenario == 'conclusion_found':
        instructions = request['params']['baseInstructions']
        for field in ('value.sources[]', 'value.source for code_read',
                      'value.originals[].reference', 'value.proposal.sources[]',
                      'content_sha256', 'output_sha256', 'memory_id and revision',
                      'value.memories[]'):
            assert field in instructions, field
    if scenario == 'conclusion_diag_empty_proposal_page':
        empty = tool('memory_search', {'query':'decision', 'proposals':True})
        assert empty['value'] == {'proposals':[], 'next':None}
    if scenario == 'conclusion_proposal_evidence':
        from proposal_evidence import investigate
        instructions = request['params']['baseInstructions']
        assert 'context_read to cover its original spans in full' in instructions
        assert 'pass value.next as cursor with the same query and proposals=true' in instructions
        assert 'cite their revisions in memories as candidate evidence only' in instructions
        schema = next(t["inputSchema"] for t in request["params"]["dynamicTools"] if t["name"] == "memory_search")
        investigate(root, tool, send, "proposals" in schema["properties"])
        assert sys.stdin.read() == ''
        raise SystemExit(0)
    if scenario == 'conclusion_read_bounds':
        for schema in request['params']['dynamicTools']:
            if schema['name'] in ('context_read', 'code_read'):
                size = schema['inputSchema']['properties']['max_bytes']
                assert (size['minimum'], size['maximum']) == (1, 16384)
                assert '1 to 16384 bytes' in size['description']
        page = tool('context_search', {'query':'Run the synthetic native hook fixture.', 'limit':4})['value']
        handle = page['events'][0]['handle']
        def read_range(start, count):
            return tool('context_read', {'handle':handle, 'start':start, 'max_bytes':count})
        original = read_range(0, 16384)['value']
        assert original['text'].startswith('甲')
        size = original['total_bytes']
        assert read_range(size, 1)['value']['text'] == ''
        assert read_range(0, 1)['value']['text'] == ''
        for start, count in [(0,0), (0,16385), (size+1,1), (1,1), (size+1,1)]:
            rejected = read_range(start, count)
            assert rejected['kind'] == 'error' and rejected['value']['code'] == 'INVALID_ARGUMENT'
        assert read_range(0, 16384)['value']['text'] == original['text']
    if scenario in ('conclusion_diag_tool', 'conclusion_diag_both'):
        for limit in (0, 17):
            rejected = tool('context_list', {'cursor':None,'limit':limit})
            assert rejected['kind'] == 'error' and rejected['value']['code'] == 'INVALID_ARGUMENT'
    if scenario == 'conclusion_pagination':
        properties = {t['name']: t['inputSchema']['properties'] for t in request['params']['dynamicTools']}
        for name in ('context_list', 'context_search'):
            limit = properties[name]['limit']
            assert (limit['minimum'], limit['maximum']) == (1, 16)
            assert '1 to 16' in limit['description']
        query = properties['context_search']['query']
        assert (query['minLength'], query['maxLength']) == (1, 512)
        assert '1 to 512' in query['description'] and 'non-whitespace' in query['description']
        for term in ('你\n\t📚', '😀' * 512):
            response = tool('context_search', {'query': term, 'limit': 1})
            assert response['kind'] == 'page', response
        pagination = json.loads(result['result']['contentItems'][0]['text'])['value']['pagination']
        assert pagination['tools'] == ['context_list', 'context_search']
        assert (pagination['min_limit'], pagination['max_limit']) == (1, 16)
        assert pagination['initial_cursor'] is None
        for name in pagination['tools']:
            args = {'query':'Run the synthetic native hook fixture.'} if name == 'context_search' else {}
            first = tool(name, dict(args, cursor=pagination['initial_cursor'], limit=pagination['min_limit']))['value']
            cursor = first[pagination['next_cursor_field']]
            assert isinstance(cursor, str) and cursor
            last = tool(name, dict(args, cursor=cursor, limit=pagination['max_limit']))['value']
            assert last[pagination['next_cursor_field']] is None
            if name == 'context_list':
                assert len(first['events']) == 1 and last['events'][0]['handle'] == cursor
                assert first['events'][0]['handle'] != cursor
            else:
                assert first['events'] == [] and last['events']
                page = last
    elif scenario == 'editor_history_search_gap':
        page = tool('context_search', {'cursor':None,'query':'controlled','limit':4})['value']
    else:
        page = tool('context_list', {'cursor':None,'limit':4})['value']
    if 'history' in scenario:
        assert page['gaps'] == ['HISTORY_GAP'], page
    if scenario in ('conclusion_read_wrong_original', 'conclusion_read_partial_retry', 'conclusion_read_retry_pages', 'conclusion_read_interrupted_retry'):
        index = 1 if scenario == 'conclusion_read_wrong_original' else 0
        handle = page['events'][index]['handle']
        if scenario == 'conclusion_read_partial_retry':
            assert tool('context_read', {'handle':handle,'start':0,'max_bytes':16384})['kind'] == 'text'
        rejected = tool('context_read', {'handle':handle,'start':0,'max_bytes':16385})
        assert rejected['kind'] == 'error' and rejected['value']['code'] == 'INVALID_ARGUMENT'
    paged_read = scenario in ('conclusion_read_pages', 'conclusion_read_hole', 'conclusion_read_retry_pages', 'conclusion_read_interrupted_retry')
    short = paged_read or scenario in ('editor_context_gap', 'conclusion_context_gap', 'conclusion_read_partial_retry')
    text = tool('context_read', {'handle':page['events'][0]['handle'],'start':0,'max_bytes':1 if short else 1024})
    assert text['kind'] == 'text'
    if scenario in ('conclusion_last_reads', 'conclusion_extra_read'):
        remaining = text['remaining_reads']
        assert remaining == 125 and seen_sources
        # Each search consumes a page read and checks up to four originals, even for a miss.
        while remaining > 5:
            reply = tool('context_search', {'query':'absent-budget-probe', 'limit':4})
            assert reply['kind'] == 'page' and not reply['value']['events']
            assert remaining - 5 <= reply['remaining_reads'] < remaining - 1
            remaining = reply['remaining_reads']
        while remaining > 1:
            reply = tool('context_read', {'handle':page['events'][0]['handle'], 'start':0, 'max_bytes':1024})
            assert reply['kind'] == 'text' and reply['remaining_reads'] == remaining - 1
            remaining = reply['remaining_reads']
        assert remaining == 1
        if scenario == 'conclusion_extra_read':
            last = tool('context_describe', {})
            assert last['kind'] == 'description' and last['remaining_reads'] == 0
            denied = tool('context_describe', {})
            assert denied['kind'] == 'error' and denied['value']['code'] == 'BUDGET_EXHAUSTED'
    if scenario == 'conclusion_pagination':
        assert text['value']['text'] == 'Run the synthetic native hook fixture.'
    if short: assert text['value']['truncated'] is True
    if paged_read:
        first = text['value']
        if scenario == 'conclusion_read_interrupted_retry':
            rejected = tool('context_read', {'handle':handle,'start':0,'max_bytes':0})
            assert rejected['kind'] == 'error' and rejected['value']['code'] == 'INVALID_ARGUMENT'
        start = first['end'] + (scenario == 'conclusion_read_hole')
        last = tool('context_read', {'handle':page['events'][0]['handle'],'start':start,'max_bytes':1024})['value']
        assert first['start'] == 0 and last['start'] == start and last['end'] == first['total_bytes'] == last['total_bytes']
        assert last['sha256'] == first['sha256'] and not last['truncated']
        if scenario in ('conclusion_read_pages', 'conclusion_read_retry_pages'):
            assert hashlib.sha256((first['text'] + last['text']).encode()).hexdigest() == first['sha256']
if scenario in ('editor_delegate_gap', 'editor_delegate_conflict_gap', 'conclusion_delegate_gap') and not hint:
    child = tool('delegate', {'hint':'child-with-limitation'})
    assert child['kind'] == 'research' and child['value']['status'] == 'incomplete', child
if scenario.startswith('delegate_'):
    branch = hint or 'root'
    if scenario == 'delegate_parents':
        for phase in ('ready', 'returned'):
            (root / f'{phase}-{os.getpid()}').touch()
            end = time.monotonic() + 8
            while len(list(root.glob(f'{phase}-*'))) != 2:
                assert time.monotonic() < end, 'parent barrier timed out'
                time.sleep(0.01)
            if phase == 'ready':
                result = tool('delegate', {'hint':'child'})
                assert result['kind'] == 'error' and result['value']['code'] == 'DELEGATION_UNAVAILABLE'
    elif scenario == 'delegate_cancel':
        if branch == 'root':
            (root / 'parent.pid').write_text(str(os.getpid()))
            tool('delegate', {'hint':'child'})
            raise AssertionError('cancelled delegate returned')
        child = subprocess.Popen(['/bin/sleep', '30'], start_new_session=True)
        (root / 'child.pid.tmp').write_text(str(child.pid))
        (root / 'child.pid.tmp').replace(root / 'child.pid')
        time.sleep(30)
    elif scenario == 'delegate_denied':
        result = tool('delegate', {'hint':'child'})
        assert result['kind'] == 'error' and result['value']['code'] == 'DELEGATION_UNAVAILABLE'
    elif scenario == 'delegate_tree':
        result = tool('delegate', {'hint':'child' if branch == 'root' else 'grandchild'})
        if branch == 'grandchild':
            assert result['kind'] == 'error' and result['value']['code'] == 'BUDGET_EXHAUSTED'
        else:
            assert result['kind'] == 'research' and result['value']['answer'] == 'bounded-context'
    elif scenario == 'delegate_failure':
        if branch == 'fail':
            send({'method':'error','params':{'threadId':'thread','turnId':'turn','error':{'message':'controlled child failure','codexErrorInfo':'unauthorized'},'willRetry':False}})
            time.sleep(30)
        elif branch == 'root':
            result = tool('delegate', {'hint':'fail'})
            assert result['kind'] == 'error' and result['value']['code'] == 'AUTH_REQUIRED'
            result = tool('delegate', {'hint':'succeed'})
            assert result['kind'] == 'research' and result['value']['answer'] == 'bounded-context'
if scenario == 'code_policy':
    assert tool('code_read', {'path':'notes.rs','start':0,'max_bytes':1024})['value']['text'] == 'memory needle\n'
    if hint == 'many-originals':
        matches = tool('context_search', {'query':'Run the synthetic native hook fixture.', 'limit':4})
        handle = matches['value']['events'][0]['handle']
        whole = tool('context_read', {'handle':handle,'start':0,'max_bytes':1024})
        assert whole['value']['text'].startswith('Run the synthetic native hook fixture.')
        for start in range(20):
            result = tool('context_read', {'handle':handle, 'start':start, 'max_bytes':1})
            assert result['kind'] == 'text' and result['value']['sources']
    (root / 'code-read-ready').touch()
    end = time.monotonic() + 15
    while not (root / 'code-read-release').exists():
        assert time.monotonic() < end, 'code policy barrier timed out'
        time.sleep(0.01)
if scenario.startswith('editor'):
    instructions = request['params']['baseInstructions']
    editor = json.loads(instructions.split('\nEditor input: ', 1)[1])
    scope = json.loads(instructions.split('\nBound scope: ', 1)[1].split('\nEditor input:', 1)[0])
    if scenario.startswith('editor_incident'):
        description = tool('context_describe', {})['value']
        (root / 'incident-context.json').write_text(json.dumps(description))
        investigation = description.get('investigation')
        assert investigation is not None, 'missing scoped incident context'
        evidence = {}
        for handle in [investigation['outcome']] + [log['handle'] for log in investigation['logs']]:
            start, text, pages = 0, '', 0
            while True:
                part = tool('context_read', {'handle':handle,'start':start,'max_bytes':16384})
                assert part['kind'] == 'text', part
                value = part['value']
                text += value['text']
                pages += 1
                if value['end'] == value['total_bytes']:
                    break
                assert value['end'] > start, value
                start = value['end']
            if handle == investigation['outcome'] and (root / 'probe-incident-read-bounds').exists():
                eof = tool('context_read', {'handle':handle, 'start':value['total_bytes'], 'max_bytes':1})
                assert eof['kind'] == 'text'
                assert eof['value']['text'] == '' and eof['value']['sources'] == []
                assert not eof['value']['truncated'] and 'min_bytes_to_advance' not in eof['value']
                missing = 'incident:log:' + str(len(investigation['logs']))
                denied = tool('context_read', {'handle':missing, 'start':value['total_bytes']+1, 'max_bytes':1})
                assert denied['kind'] == 'error' and denied['value']['code'] == 'READ_DENIED'
            if handle != investigation['outcome']:
                log = json.loads(text)
                raw = log['text'].encode() if log['encoding'] == 'utf8' else bytes.fromhex(log['raw_hex'])
                if (root / 'probe-incident-read-bounds').exists():
                    offset = text.encode().index('中'.encode())
                    small = tool('context_read', {'handle':handle,'start':offset,'max_bytes':1})['value']
                    assert small['start'] == small['end'] == offset and small['truncated']
                    assert small['text'] == '' and small['sources'] == [] and small['min_bytes_to_advance'] == 3
                    retried = tool('context_read', {'handle':handle,'start':offset,'max_bytes':small['min_bytes_to_advance']})['value']
                    assert retried['text'] == '中' and retried['sources']
            else:
                raw = text.encode()
            evidence[handle] = dict(sha256=hashlib.sha256(raw).hexdigest(), bytes=len(raw), pages=pages)
        (root / 'incident-evidence.json').write_text(json.dumps(evidence))
    if not editor['targets']:
        tool('code_read', {'path':'notes.rs','start':0,'max_bytes':4096})
        editor_report = dict(classification='retrieval_gap', reason='No relevant memory was attached to the controlled run.', patch=None)
    else:
        target = editor['targets'][0]
        expanded = tool('memory_get', {'memory_id':target['memory_id'], 'revision':target['expected_revision']})['value']
        draft = expanded['memory']['data']['revision']['memory']['record']['draft']
        code = tool('code_read', {'path':'notes.rs','start':0,'max_bytes':4096})['value']
        assert 'Linux' in code['text']
        if scenario == 'editor_tool_gap':
            failed = tool('memory_search', {'query':'platform'})
            assert failed['kind'] == 'error' and failed['value']['source_code'] == 'INDEX_NOT_READY', failed
        elif scenario == 'editor_workspace_gap':
            (root / 'workspace' / 'notes.rs').write_text('// The Linux fixture changed during investigation.\n')
            changed = tool('code_read', {'path':'notes.rs','start':0,'max_bytes':4096})['value']
            assert changed['changed'] is True
        elif scenario == 'editor_original_gap':
            assert expanded['truncated'] is True
            draft['source_spans'] = [item['reference'] for item in expanded['originals']]
        draft['claim'] = 'Only the Linux fixture build passed; other platforms were not tested.'
        draft['source_spans'].append(code['source'])
        patch = dict(scope=scope, changes=[dict(target, draft=draft)], reason='Limit the claim to the observed fixture.',
                     evidence=draft['source_spans'], expires_at_ms=editor['expires_at_ms'])
        editor_report = dict(classification='memory_error', reason='The fixture does not establish behavior on other platforms.', patch=patch)
    if scenario == 'editor_environment':
        editor_report.update(classification='environment', reason='The environment failed; no memory error was established.', patch=None)
    elif scenario == 'editor_insufficient':
        editor_report.update(classification='insufficient_evidence', reason='No reproducible contradiction was established.', patch=None)
    elif scenario == 'editor_unread':
        patch['evidence'].append(dict(patch['evidence'][0], event_id='unread-evidence'))
    elif scenario == 'editor_target':
        patch['changes'][0]['memory_id'] = 'unlisted-target'
    elif scenario == 'editor_scope':
        draft['scope']['project'] = None
    elif scenario == 'editor_forged':
        draft['approval'] = {'actor':'human'}
    elif scenario in ('editor_wait', 'editor_incident_wait'):
        (root / 'editor-ready').touch()
        end = time.monotonic() + 15
        while not (root / 'editor-release').exists():
            assert time.monotonic() < end, 'editor barrier timed out'
            time.sleep(0.01)
    if scenario.startswith('editor_incident_') and scenario != 'editor_incident_wait':
        classification = scenario.removeprefix('editor_incident_')
        editor_report.update(classification=classification, reason='Controlled classification fixture: ' + classification)
        if classification not in ('memory_error', 'stale_conditions'):
            editor_report['patch'] = None
if scenario == 'research':
    found = tool('memory_search', {'query':'offline'})['value']
    item = next(item for item in found['items'] if item['memory']['revision']['key']['id'] == 'offline')
    revision = item['memory']['revision']['commit_seq']
    denied = tool('memory_get', {'memory_id':'private','revision':revision})
    assert denied['kind'] == 'error' and denied['value']['code'] == 'READ_DENIED'
    expanded = tool('memory_get', {'memory_id':'offline','revision':revision})['value']
    assert 'offline' in expanded['originals'][0]['output']
    other = tool('memory_search', {'query':'weather'})['value']
    assert any(item['memory']['revision']['key']['id'] == 'weather' for item in other['items'])
    assert tool('code_search', {'paths':['notes.rs'],'query':'needle'})['value']['matches']
    first = tool('code_read', {'path':'notes.rs','start':0,'max_bytes':1024})['value']
    assert first['text'] == 'memory needle\n' and first['changed'] is False
    (root / 'workspace' / 'notes.rs').write_text('memory needle changed\n')
    second = tool('code_read', {'path':'notes.rs','start':0,'max_bytes':1024})['value']
    assert second['changed'] is True and second['sha256'] != first['sha256']
    denied = tool('code_read', {'path':'../scenario','start':0,'max_bytes':1024})
    assert denied['kind'] == 'error' and denied['value']['code'] == 'READ_DENIED'
send({'method': 'turn/moderationMetadata', 'params': {'threadId': 'thread', 'turnId': 'turn', 'metadata': {}}})
if scenario == 'duplicate_call':
    send(call); time.sleep(30)
usage(20, 4)
final = {'method': 'turn/completed', 'params': {'threadId': 'thread', 'turn': {'id': 'turn', 'status': 'completed', 'error': None, 'items': [{'type': 'agentMessage', 'id': 'answer', 'phase': 'final_answer', 'text': '{"answer":"bounded-context"}'}]}}}
if hint == 'long-output':
    final['params']['turn']['items'][0]['text'] = json.dumps({'answer':'说明' * 2500 + '；仅在全部测试通过时适用。'}, ensure_ascii=False)
if scenario.startswith('conclusion_') or 'status' in turn_request['params']['outputSchema']['properties']:
    conclusion = dict(answer=json.loads(final['params']['turn']['items'][0]['text'])['answer'],
        status='found' if seen_sources or seen_memories else 'incomplete', sources=seen_sources,
        memories=seen_memories, conditions=[], conflicts=[], gaps=[] if seen_sources or seen_memories else ['no_evidence'])
    if scenario in ('conclusion_applicability', 'conclusion_context_gap'):
        instructions = request['params']['baseInstructions']
        assert 'put application caveats in the answer' in instructions
        assert 'report missing checks as gaps' in instructions
        fields = turn_request['params']['outputSchema']['properties']
        assert 'For incomplete, include at least one gap or conflict' in fields['status']['description']
        assert 'Every gap makes publication incomplete' in fields['gaps']['description']
        assert 'caveats about applying a recorded decision' in fields['answer']['description']
        conclusion['answer'] = 'The evidence records the decision. Its implementation has not been verified.'
    if scenario == 'code_policy' and hint == 'many-originals':
        conclusion.update(answer='Use the recorded result only after the full check.',
                          conditions=['Only for the tested input.'],
                          conflicts=['The earlier observation differed.'],gaps=['original_gap'])
    if scenario.startswith('editor'):
        conclusion['answer'] = json.dumps(editor_report)
        if scenario.endswith('_gap') and not hint:
            assert conclusion['status'] == 'found' and conclusion['gaps'] == []
            (root / 'model-coverage.json').write_text(json.dumps({'status':conclusion['status'], 'gaps':conclusion['gaps']}))
        if scenario == 'editor_uncertain':
            conclusion.update(status='incomplete', gaps=['unverified_platform'])
    if hint == 'child-with-limitation':
        if scenario == 'editor_delegate_conflict_gap':
            conclusion.update(status='incomplete', conflicts=['The child found conflicting evidence.'])
        else:
            conclusion.update(status='incomplete', gaps=['child_limit'])
    if scenario in ('conclusion_diag_report', 'conclusion_diag_both'):
        conclusion['gaps'] = ['INVALID_ARGUMENT']
    if scenario in ('conclusion_diag_unsearched', 'conclusion_diag_empty_proposal_page'):
        conclusion.update(status='no_hit', answer='No result.', sources=[], memories=[], gaps=[])
    if scenario == 'conclusion_no_hit':
        tool('context_search', {'cursor':None,'query':'absent-conclusion-query','limit':4})
        conclusion.update(status='no_hit', answer='No reliable relevant result in the searched scope.', sources=[], memories=[], gaps=[])
    elif scenario == 'conclusion_forged':
        conclusion['sources'] = [dict(seen_sources[0], event_id='private/unissued')]
    elif scenario == 'conclusion_conflict':
        conclusion['conditions'] = ['Only for the original local environment.']
        conclusion['conflicts'] = ['The two observations disagree.']
    final['params']['turn']['items'][0]['text'] = json.dumps(conclusion, ensure_ascii=False)
if scenario == 'malformed_final': final['params']['turn']['items'][0]['text'] = '{"answer":"ok","authority":"forged"}'
send(final)
if scenario == 'double_final': send(final)
assert sys.stdin.read() == ''

if scenario == 'nonzero': raise SystemExit(9)
