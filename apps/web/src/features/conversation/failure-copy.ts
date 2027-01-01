import { t } from "../../kernel/i18n.ts";

/** Live retries carry a provider kind, terminal failures a stable code. */
export function failureCopy(code:string, retry = false) {
  function describe(reason:string, action:string, status?:string) {
    const cause = t("failure." + reason, status ? {status} : undefined);
    return retry ? cause : t("failure.combine",{cause,action:t("failure.action." + action)});
  }
  const key = code.startsWith("provider.") ? code.slice(9) : code.toLowerCase();
  switch (key) {
    case "auth":
    case "authentication":
    case "unauthorized":
    case "invalid_api_key":
    case "invalid_token": return describe("credentials", "checkKey");
    case "missing_credential": return describe("missing", "addKey");
    case "invalid_credential": return describe("invalid", "addKey");
    case "account_sign_in_required":
    case "account_token_invalid":
    case "account_signed_out": return describe("signIn", "signIn");
    case "permission": return describe("permission", "access");
    case "quota":
    case "account_quota": return describe("quota", "quota");
    case "transport": return describe("transport", "network");
    case "timeout": return describe("timeout", "later");
    case "stream_closed": return describe("closed", "retry");
    case "rate_limited":
    case "rate_limit": return describe("rate", "later");
    case "server": return describe("server", "later");
    case "empty_response": return describe("empty", "retry");
    case "tool.invalid_arguments":
    case "invalid_tool_arguments": return describe("arguments", "retry");
    case "protocol":
    case "malformed_response":
    case "invalid_response": return describe("unreadable", "address");
    case "output_validation": return describe("validation", "retry");
    case "pi_ai_error": return describe("model", "model");
    case "no_adapter": return describe("unavailable", "model");
    case "not_found":
    case "unknown_model": return describe("unknownModel", "address");
    case "unsupported":
    case "model_unsupported": return describe("unsupported", "model");
    case "client_upgrade_required": return describe("upgrade", "upgrade");
    case "unsupported_reasoning_effort": return describe("effort", "effort");
    case "invalid_config": return describe("config", "settings");
    case "context_limit":
    case "context_window_exceeded": return describe("context", "compact");
    case "model_switch_compaction_failed": return describe("switch", "larger");
    case "content_refused": return describe("refused", "edit");
    case "unsupported_content": return describe("content", "model");
    case "artifact":
    case "files_api": return describe("files", "resend");
    case "image_offload_required": return describe("images", "images");
    case "invalid_request": return describe("request", "settings");
    case "dispatch_uncertain": return describe("uncertain", "check");
    case "remote_expired": return describe("expired", "retry");
    case "cancelled":
    case "aborted": return describe("cancelled", "retry");
    case "tool.not_admitted": return describe("tool", "tools");
    case "tool.execution": return describe("execution", "check");
    case "workspace.admission": return describe("workspace", "workspace");
    case "interrupted": return describe("interrupted", "check");
    default: {
      const status = /^http_(\d{3})$/.exec(key)?.[1];
      if (!status) return describe("internal","report");
      return describe("http",status === "401" ? "checkKey" : "address",status);
    }
  }
}
