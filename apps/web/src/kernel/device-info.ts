type DeviceField = "platform" | "browserName" | "browserVersion" | "osVersion" | "formFactor" | "model";
export interface BrowserDeviceInfo extends Partial<Record<DeviceField, string>> {
  source: "browser";
  evidence: Partial<Record<DeviceField, "browser-feature" | "user-agent">>;
  missing: Partial<Record<DeviceField, "unsupported" | "unavailable">>;
}

const browsers = [
  ["Edge", /\bEdg(?:A|iOS|e)?\/([\d.]+)/],
  ["Opera", /\bOP(?:R|iOS)\/([\d.]+)/],
  ["Firefox", /\b(?:Firefox|FxiOS)\/([\d.]+)/],
  ["Chromium", /\bChromium\/([\d.]+)/],
  ["Chrome", /\b(?:Chrome|CriOS|HeadlessChrome)\/([\d.]+)/],
  ["Safari", /\bVersion\/([\d.]+).*Safari\//],
] as const;

/** Descriptions only. Reduced user-agent tokens cannot identify a Windows release or a device. */
export function getClientInfo(nav: Pick<Navigator,"userAgent" | "platform" | "maxTouchPoints"> & {standalone?: boolean} = globalThis.navigator): BrowserDeviceInfo {
  const ua = nav?.userAgent ?? "";
  const info: BrowserDeviceInfo = {source:"browser", evidence:{}, missing:{}};
  for (const [browserName, pattern] of browsers) {
    const version = pattern.exec(ua)?.[1];
    if (!version) continue;
    info.browserName = browserName;
    info.browserVersion = version.replace(/^(\d+)\.0\.0\.0$/, "$1");
    break;
  }

  if (/\b(iPhone|iPad|iPod)\b/.test(ua)) {
    info.platform = "iOS";
    info.formFactor = ua.includes("iPad") ? "tablet" : "mobile";
    const version = /\bOS ([\d_]+)/.exec(ua)?.[1]?.replaceAll("_", ".");
    // Recent Safari versions freeze the OS at an older release.
    if (version && !(parseInt(info.browserVersion ?? "") >= 26 && parseInt(version) <= 18)) info.osVersion = version;
  } else if (ua.includes("Android")) {
    info.platform = "Android";
    if (ua.includes("Mobile")) info.formFactor = "mobile";
    else if (ua.includes("Tablet")) info.formFactor = "tablet";
    if (!ua.includes("Android 10; K")) {
      info.osVersion = /Android ([\d.]+)/.exec(ua)?.[1];
      info.model = /Android [\d.]+; (?:[\w-]+; )?([^;()]+?) Build\//.exec(ua)?.[1];
    }
  } else if (ua.includes("Macintosh") && nav.platform === "MacIntel" && nav.maxTouchPoints > 1 && typeof nav.standalone === "boolean") {
    info.platform = "iOS";
    info.formFactor = "tablet";
    info.evidence.platform = info.evidence.formFactor = "browser-feature";
  } else {
    info.platform = ua.includes("Windows NT") ? "Windows" : ua.includes("CrOS") ? "Chrome OS" :
      ua.includes("Macintosh") ? "macOS" : ua.includes("Linux") ? "Linux" : undefined;
    if (info.platform) info.formFactor = "desktop";
    if (info.platform === "macOS") {
      const version = /Mac OS X ([\d_.]+)/.exec(ua)?.[1]?.replaceAll("_", ".");
      if (version !== "10.15.7") info.osVersion = version;
    }
  }

  for (const field of ["browserName","browserVersion","platform","osVersion","formFactor","model"] as const) {
    if (info[field]) info.evidence[field] ??= "user-agent";
    else info.missing[field] = nav ? "unavailable" : "unsupported";
  }
  return info;
}
