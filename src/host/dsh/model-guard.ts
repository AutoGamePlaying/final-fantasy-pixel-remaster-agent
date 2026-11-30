/**
 * The model guard for the AI player (M8). 10-20: the user chose DeepSeek Flash only; the old
 * Python client enforced it with `ALLOWED_MODELS = (DEFAULT_MODEL,)`. dsh's model selection is a
 * deployment/profile fact, so this plugin cannot set it here, but it can refuse to operate a
 * session that was bound to any other model. The profile note in cordis.patch.yml is the first
 * line of defence; this guard keeps a stale or manually rewritten session from playing.
 *
 * Only documented dsh extension points are used: the model is `agent.options.model`
 * (@deepseek-ai/dsh-agent AgentOptions) and the denial is a `ctx.tools.guard` reason
 * (@deepseek-ai/dsh-tools).
 */

import type { Agent } from "@deepseek-ai/dsh-agent";
import type { ToolGuard } from "@deepseek-ai/dsh-tools";

/** The only model an AI player session may use. */
export const ALLOWED_MODELS: readonly string[] = ["deepseek-flash"];

export function isAllowedModel(model: string | undefined): boolean {
  return model !== undefined && ALLOWED_MODELS.includes(model);
}

/** The one Chinese sentence the model sees when its session uses a forbidden model. */
export function modelBlockedText(model: string | undefined): string {
  return (
    `AI 玩家只允许使用 ${ALLOWED_MODELS.join("、")}，这个会话绑定的是 ` +
    `${model === undefined ? "未指定的模型" : `「${model}」`}，所以工具都被拒绝。` +
    "请让用户把会话和 dsh profile 的模型改成 deepseek-flash 后再继续。"
  );
}

/**
 * A monotonic guard that denies every tool call when the agent is not on an allowed model.
 * `agent.options` is the live per-agent route (dsh-agent's AgentOptions), so a later model
 * switch is seen without re-mounting the tool set.
 */
export function modelToolGuard(agent: Pick<Agent, "options">): ToolGuard {
  return () => {
    const model = agent.options.model;
    return isAllowedModel(model) ? undefined : modelBlockedText(model);
  };
}
