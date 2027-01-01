import { bridge, binary, args } from './config.js';

let root;
const children = new Map();
const revisionConflict = Symbol('REVISION_CONFLICT');

function stateFor(agent) {
  if (!root || !agent) return root;
  if (!children.has(agent)) children.set(agent, {session: root.session, cwd: root.cwd, agent, cursor: 0});
  return children.get(agent);
}

async function send($, event) {
  const result = await $.process.run([bridge, ...args, 'adapter', 'claude-call'], {
    stdin: JSON.stringify(event), timeoutMs: 15000,
  });
  if (result.isStdoutTruncated || result.isStderrTruncated || result.stdout.length > 32768)
    throw new Error('BINDING_UNAVAILABLE');
  const failed = result.exitCode === 1 && !result.stdout && result.stderr?.length <= 32768;
  if (result.exitCode !== 0 && !failed) throw new Error('BINDING_UNAVAILABLE');
  const response = JSON.parse(failed ? result.stderr : result.stdout);
  if (event.op === 'decision' && event.action?.action === 'correct' && response.schema_version === 1 &&
      response.data == null && response.error?.code === 'REVISION_CONFLICT') return revisionConflict;
  if (failed || response.error || !response.data) throw new Error('BINDING_UNAVAILABLE');
  return response.data;
}

async function sync($, selected) {
  const state = selected && {...selected};
  if (state && state.tip && await $.session.id() === state.session) {
    await ensureRegistration($, state);
    await send($, {op: 'sync', registration: state.registration, tip: state.tip});
  }
}

async function ensureRegistration($, state, seen = new Set()) {
  if (!state.registration) {
    if (seen.has(state.agent) || seen.size >= 32) throw new Error('CALLER_AMBIGUOUS');
    seen.add(state.agent);
    let event;
    if (state.agent) {
      const native = (await $.agent.list()).find(agent => agent.id === state.agent);
      if (!native) throw new Error('CALLER_AMBIGUOUS');
      const parent = native.parentId ? children.get(native.parentId) : root;
      if (!parent || parent.session !== state.session) throw new Error('CALLER_AMBIGUOUS');
      await ensureRegistration($, parent, seen);
      event = {op: 'register_child', parent_registration: parent.registration, agent_id: state.agent};
    } else {
      const home = await $.env.get('CLAUDE_CONFIG_DIR') || ((await $.env.get('HOME')) + '/.claude');
      if (!home.startsWith('/')) throw new Error('BINDING_UNAVAILABLE');
      event = {op: 'register', binary, session_id: state.session,
        transcript_path: state.transcript, cwd: state.cwd, start_kind: state.start, native_home:home};
    }
    const registered = await send($, event);
    state.registration = registered.registration;
  }
}

export function register(on) {
  on('session.start', async ($, e, next) => {
    await $.tool.register({name:'decision', description:'Call directly without current_turn. Use recall with project and query. For unattended Grill, call grillme (optional project and query). In this turn use its invocation_id as grill_invocation for answers and choose. Compare answers, then choose with question_id, role and reason. Use correct with a full claim and either memory_id plus revision or a complete grill_group. In qualifiers supply only conditions or assumptions lists to replace.',
      inputSchema:{type:'object',required:['action'],properties:{action:{enum:['recall','grillme','answers','choose','correct']},project:{type:'string'},query:{type:'string'},memory_id:{type:'string'},revision:{type:'integer',minimum:1},claim:{type:'string'},
        grill_invocation:{type:'string'},question_id:{type:'string'},role:{enum:['expert','reviewer']},reason:{type:'string'},
        grill_group:{type:'object',required:['job_id','question_id','targets'],properties:{job_id:{type:'string'},question_id:{type:'string'},
          targets:{type:'array',minItems:2,maxItems:3,items:{type:'object',required:['role','memory_id','revision','claim'],
            properties:{role:{type:'string'},memory_id:{type:'string'},revision:{type:'integer',minimum:1},claim:{type:'string'}},additionalProperties:false}}},additionalProperties:false},
        qualifiers:{type:'object',properties:{conditions:{type:'array',items:{type:'string'}},assumptions:{type:'array',items:{type:'string'}}},additionalProperties:false}},additionalProperties:false},isDeferred:false});
    await $.tool.register({name:'current_turn', description:'Read the original user text and verified source spans for this native turn.', inputSchema:{type:'object',properties:{},additionalProperties:false},isDeferred:false});
    await $.tool.register({name:'consult',
      description:'Consult saved user context. A pending result contains a durable job_id; retrieve it with akasha-otsuge consult show JOB_ID or cancel with akasha-otsuge job cancel JOB_ID.',
      inputSchema:{type:'object',properties:{hint:{type:['string','null'],maxLength:512}},additionalProperties:false},
      isDeferred:false});
    return next(e);
  });
  for (const tool of ['mcp__akasha-otsuge__current_turn','mcp__akasha-otsuge__consult']) on('tool.check', {tool}, async () => ({decision:'allow'}));
  on('classic.SessionStart', async ($, e, next) => {
    const state = {session: e.session_id, transcript: e.transcript_path, cwd: e.cwd, cursor: 0, start: e.source};
    root = state;
    children.clear();
    if (e.session_id !== await $.session.id()) throw new Error('CALLER_AMBIGUOUS');
    return next(e);
  });
  on('turn.start', async ($, e, next) => {
    const state = stateFor(e.agentId);
    const generation = root;
    if (state && await $.session.id() === state.session && root === generation) state.turn = e.turnId;
    return next(e);
  });
  on('session.append', async ($, e, next) => {
    const state = stateFor(e.agentId);
    const generation = root;
    const result = await next(e);
    // Queue and local-command notifications can be absent from the transcript file.
    if (e.door !== 'queue' && e.door !== 'command' && result?.uuid && state && await $.session.id() === state.session && root === generation) {
      state.tip = result.uuid; state.cursor += 1;
      await ensureRegistration($, state);
    }
    return result;
  });
  on('turn.complete', async ($, e, next) => {
    const result = await next(e);
    await sync($, stateFor(e.agentId));
    return result;
  });
  on('classic.SubagentStop', async ($, e, next) => {await sync($, children.get(e.agent_id)); return next(e);});
  on('classic.SessionEnd', async ($, e, next) => {await sync($, root); return next(e);});
  for (const op of ['decision','current_turn','consult']) on('tool.call', {tool: 'mcp__akasha-otsuge__' + op}, async ($, e, next) => {
    if (e.hint != null && (typeof e.hint !== 'string' || [...e.hint].length > 512)) return {deny:'INVALID_ARGUMENT'};
    // Freeze the event fence before any await can allow another turn to advance it.
    const selected = e.agentId ? children.get(e.agentId) : root;
    const generation = root;
    const caller = selected && {...selected};
    if (!caller || !caller.turn || !caller.tip || await $.session.id() !== caller.session)
      return {deny: 'BINDING_UNAVAILABLE'};
    const cwd = await $.session.cwd();
    // Descendants inherit the registered workspace; changing it needs a new session.
    if (cwd !== caller.cwd) return {deny: 'BINDING_UNAVAILABLE'};
    await ensureRegistration($, caller);
    if (root !== generation) return {deny: 'BINDING_UNAVAILABLE'};
    const action=op === 'decision' ? Object.fromEntries(['action','project','query','grill_invocation','question_id','role','reason','memory_id','revision','claim','qualifiers','grill_group'].filter(key=>Object.hasOwn(e,key)).map(key=>[key,e[key]])) : undefined;
    const result = await send($, {op, ...(action ? {action} : {}), ...(op === 'consult' ? {args:{hint:e.hint ?? null}} : {}), call:{
      registration:caller.registration, session_id:caller.session, agent_id:caller.agent || null,
      turn_id:caller.turn, tool_call_id:e.tool_use_id, cursor:caller.cursor, tip:caller.tip}});
    if (result === revisionConflict) return {deny:'REVISION_CONFLICT'};
    return {result:JSON.stringify(op === 'consult' ? result : {schema_version:1,data:result})};
  }).catch(() => ({deny:'BINDING_UNAVAILABLE'}));
}
