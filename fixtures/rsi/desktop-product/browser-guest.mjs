export async function inspectBrowser({protocol, port}) {
  const call = (operation, wire = protocol) => window.__RSI_DESKTOP_INVOKE__(JSON.stringify({protocol:wire, operation}));
  const refuse = async (operation, wire) => {
    try { await call(operation, wire); } catch { return true; }
    throw new Error("Expected Desktop refusal");
  };
  const act = (tab, action) => call({kind:"browser", tab, action});
  const details = await call({kind:"device_info"});
  if (typeof details !== "string" || !details.length) throw new Error("Missing device details");
  await refuse({kind:"device_info"}, {...protocol, version:protocol.version-1});
  for (const host of ["127.0.0.1","localhost","[::1]"]) {
    const url = `http://${host}:${location.port}/`;
    await refuse({kind:"browser", tab:700, action:{kind:"open", workspace:"a", url, shortcuts:[]}});
  }
  const seen = [];
  const onGuest = ({detail}) => { seen.push(detail); };
  addEventListener("rsi-browser", onGuest);
  function address(name) {
    return `http://127.0.0.1:${port}/guest-page?case=${name}&port=${location.port}`;
  }
  async function check(name, expected) {
    const start = performance.now();
    do {
      const state = seen.find(item => !item.busy && item.url?.includes("/guest-ready?") &&
        new URL(item.url).searchParams.get("case") === name);
      if (state) {
        const query = new URL(state.url).searchParams;
        if (query.get("previous") !== expected || query.get("isolated") !== "true") {
          throw new Error(`Guest isolation failed for ${name}`);
        }
        return {name, previous:expected, isolated:true, probe:query.get("probe")};
      }
      await new Promise(resolve => setTimeout(resolve, 30));
    } while (performance.now() - start < 12000);
    throw new Error(`Guest ${name} timed out, events ${JSON.stringify(seen.map(s=>[s.tab,s.busy,s.failed]))}`);
  }
  const reports = [];
  try {
    for (const [tab, workspace, previous] of [[701,"a","empty"],[702,"a","present"],[703,"b","empty"]]) {
      const name = String(tab);
      await act(tab,{kind:"open", workspace, url:address(name), bounds:null, shortcuts:[]});
      reports.push(await check(name, previous));
    }
    for (const tab of [701,702,703]) await act(tab,{kind:"close"});
    const input = document.querySelector(".rsi-browser-address");
    input.value = address("visible");
    input.form.requestSubmit();
    reports.push(await check("visible","empty"));
    if (document.querySelector(".rsi-browser-viewport iframe")) throw new Error("Unexpected workbench child frame");
    return {reports, hostRefusals:3, versionRefused:true, deviceInfo:true};
  } finally {
    removeEventListener("rsi-browser", onGuest);
  }
}
