import { Type } from '@earendil-works/pi-ai';
import { getAgentDir, VERSION, type ExtensionAPI } from '@earendil-works/pi-coding-agent';
import bridge from './bridge.cjs';

const DEFAULTS = {};

export default function (pi: ExtensionAPI) {
  if (VERSION !== '1.4.0') throw new Error('ADAPTER_UNSUPPORTED');
  if ('AKASHA_PI_RUN_SOCKET' in process.env || 'AKASHA_PI_RUN_TOKEN' in process.env) {
    const cursor = Type.Optional(Type.Union([Type.String(), Type.Null()]));
    const limit = Type.Integer({ minimum: 1, maximum: 16 });
    const object = properties => Type.Object(properties, { additionalProperties: false });
    bridge.registerRunner(pi, getAgentDir, DEFAULTS, VERSION, {
      memory_search: object({
        query: Type.String({ maxLength: 512 }),
        proposals: Type.Optional(Type.Boolean({ description: 'Search tentative proposals supported by originals already read.' })),
        cursor,
      }),
      memory_get: object({ memory_id: Type.String(), revision: Type.Integer({ minimum: 1 }) }),
      code_search: object({ paths: Type.Array(Type.String(), { minItems: 1, maxItems: 16 }), query: Type.String({ maxLength: 512 }) }),
      code_read: object({ path: Type.String(), start: Type.Integer({ minimum: 0 }), max_bytes: Type.Integer({ minimum: 1, maximum: 16384 }) }),
      delegate: object({ hint: Type.String({ maxLength: 512 }) }),
      context_describe: object({}),
      context_list: object({ cursor, limit }),
      context_read: object({ handle: Type.String(), start: Type.Integer({ minimum: 0 }), max_bytes: Type.Integer({ minimum: 1, maximum: 16384 }) }),
      context_search: object({ cursor, query: Type.String({ minLength: 1, maxLength: 512, description: 'Include at least one non-whitespace character.' }), limit }),
    });
    return;
  }
  bridge.registerCaller(pi, getAgentDir, DEFAULTS, Type.Object({
    hint: Type.Optional(Type.Union([Type.String({ maxLength: 512 }), Type.Null()])),
  }, { additionalProperties: false }), Type.Object({
    action: Type.Union([Type.Literal('recall'), Type.Literal('grillme'), Type.Literal('answers'), Type.Literal('choose'), Type.Literal('correct')]),
    project: Type.Optional(Type.String()),
    query: Type.Optional(Type.String()),
    grill_invocation: Type.Optional(Type.String()),
    question_id: Type.Optional(Type.String()),
    role: Type.Optional(Type.Union([Type.Literal('expert'), Type.Literal('reviewer')])),
    reason: Type.Optional(Type.String()),
    memory_id: Type.Optional(Type.String()),
    revision: Type.Optional(Type.Integer({minimum:1})),
    claim: Type.Optional(Type.String()),
    grill_group: Type.Optional(Type.Object({
      job_id: Type.String(), question_id: Type.String(),
      targets: Type.Array(Type.Object({
        role: Type.String(), memory_id: Type.String(), revision: Type.Integer({minimum:1}), claim: Type.String(),
      }, {additionalProperties:false}), {minItems:2,maxItems:3}),
    }, {additionalProperties:false})),
    qualifiers: Type.Optional(Type.Object({
      conditions: Type.Optional(Type.Array(Type.String())),
      assumptions: Type.Optional(Type.Array(Type.String())),
    }, { additionalProperties: false })),
  }, { additionalProperties: false }));
}
