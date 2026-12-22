/**
 * Single in-tree declaration of all Host wire-contract versions used by the Web
 * client. Verified at build time (`apps/web/build.mjs`) and test time
 * (`apps/web/test/wire-contracts.test.mjs`) against every crate's
 * `wire-contract.json` and `apps/devtools/packages.mjs` `webRequirements()`.
 */

export const MODELS_API = "rsi-ai-models-api/3";
export const DEVICE_API = "rsi-api-device-api/5";
export const API_PROTOCOL = "rsi-api-protocol/6";
export const CONFIG_API = "rsi-configuration-api/16";
export const DIRECTORY_PICKER_API_CONTRACT = "rsi-directory-picker-api/10";
export const HISTORY_API = "rsi-history-api/6";
export const NAVIGATION_API = "rsi-navigation-api/23";
export const PLUGIN_HOST_API = "rsi-plugin-host-api/1";
export const SESSION_API = "rsi-session-api/81";
export const FILES_API = "rsi-session-files/15";
export const SESSION_SURFACES_API = "rsi-session-surfaces-api/2";
export const SETTINGS_API = "rsi-settings-api/7";
export const UI_API = "rsi-ui-api/4";
export const WEB_ASSETS_API = "rsi-web-assets-api/5";
export const WORKSPACE_API = "rsi-workspace-api/6";
export const WORKSPACE_DEFAULT_API = "rsi-workspace-default-api/3";
export const WORKSPACE_PLUGINS_API = "rsi-workspace-plugins-api/2";
export const WORKSPACE_REVIEW_API = "rsi-workspace-review-api/8";

export const WIRE_CONTRACTS = Object.freeze([
  MODELS_API,
  DEVICE_API,
  API_PROTOCOL,
  CONFIG_API,
  DIRECTORY_PICKER_API_CONTRACT,
  HISTORY_API,
  NAVIGATION_API,
  PLUGIN_HOST_API,
  SESSION_API,
  FILES_API,
  SESSION_SURFACES_API,
  SETTINGS_API,
  UI_API,
  WEB_ASSETS_API,
  WORKSPACE_API,
  WORKSPACE_DEFAULT_API,
  WORKSPACE_PLUGINS_API,
  WORKSPACE_REVIEW_API,
]);
