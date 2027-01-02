/**
 * Single in-tree declaration of all Host wire-contract versions used by the Web
 * client. Verified at build time (`apps/web/build.mjs`) and test time
 * (`apps/web/test/wire-contracts.test.mjs`) against every crate's
 * `wire-contract.json` and `apps/devtools/packages.mjs` `webRequirements()`.
 */

export const MODELS_API = "rsi-ai-models-api/4";
export const DEVICE_API = "rsi-api-device-api/6";
export const API_PROTOCOL = "rsi-api-protocol/6";
export const CONFIG_API = "rsi-configuration-api/20";
export const DIRECTORY_PICKER_API_CONTRACT = "rsi-directory-picker-api/11";
export const HISTORY_API = "rsi-history-api/8";
export const NAVIGATION_API = "rsi-navigation-api/26";
export const PLUGIN_HOST_API = "rsi-plugin-host-api/1";
export const SCHEDULE_API = "rsi-schedule/2";
export const SESSION_API = "rsi-session-api/90";
export const MEDIA_API = "rsi-media-api/4";
export const FILES_API = "rsi-session-files/19";
export const SESSION_SURFACES_API = "rsi-session-surfaces-api/2";
export const SETTINGS_API = "rsi-settings-api/9";
export const UI_API = "rsi-ui-api/4";
export const WEB_ASSETS_API = "rsi-web-assets-api/5";
export const WORKSPACE_API = "rsi-workspace-api/9";
export const WORKSPACE_DEFAULT_API = "rsi-workspace-default-api/4";
export const WORKSPACE_PLUGINS_API = "rsi-workspace-plugins-api/2";
export const WORKSPACE_REVIEW_API = "rsi-workspace-review-api/9";

export const WIRE_CONTRACTS = Object.freeze([
  MODELS_API,
  DEVICE_API,
  API_PROTOCOL,
  CONFIG_API,
  DIRECTORY_PICKER_API_CONTRACT,
  HISTORY_API,
  SCHEDULE_API,
  NAVIGATION_API,
  PLUGIN_HOST_API,
  SESSION_API,
  FILES_API,
  MEDIA_API,
  SESSION_SURFACES_API,
  SETTINGS_API,
  UI_API,
  WEB_ASSETS_API,
  WORKSPACE_API,
  WORKSPACE_DEFAULT_API,
  WORKSPACE_PLUGINS_API,
  WORKSPACE_REVIEW_API,
]);
