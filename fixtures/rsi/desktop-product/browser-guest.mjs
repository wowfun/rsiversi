export async function inspectBrowser({protocol, port}) {
  const call = (operation, wire = protocol) => window.__RSI_DESKTOP_INVOKE__(JSON.stringify({protocol:wire, operation}));
  const refuse = async (operation, wire) => {
    try { await call(operation, wire); } catch { return true; }
    throw new Error("Expected Desktop refusal");
  };
  const act = (tab, action) => call({kind:"browser", tab, action});
  const details = await call({kind:"device_info"});
  if (!/^platform=\w+; app_arch=\w+/u.test(details)) throw new Error("Missing device details");
  await refuse({kind:"device_info"}, {...protocol, version:protocol.version-1});
  const hosts = ["127.0.0.1","127.1","127.12.1.2","localhost","sub.localhost","[::1]","[::ffff:127.0.0.1]"];
  const open = (workspace,url,setup={bounds:null,shortcuts:[],recording:false}) =>
    ({kind:"open",workspace:workspace.repeat(64),url,setup});
  for (const host of hosts) {
    const url = `http://${host}:${location.port}/`;
    await refuse({kind:"browser",tab:700,action:open("a",url)});
  }
  await refuse({kind:"browser",tab:700,action:{...open("a",address("missing")),workspace:null}});
  await refuse({kind:"browser",tab:700,action:open("a",address("missing"),null)});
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
        const redirect = query.get("redirect");
        if (name === "guards" && redirect !== "blocked") throw new Error("Host navigation escaped guest");
        if (name === "initial" && query.get("address") !== "intact") {
          throw new Error("The guest did not receive the complete normalized address");
        }
        return {name, previous:expected, isolated:true, probe:query.get("probe"),redirect};
      }
      await new Promise(resolve => setTimeout(resolve, 30));
    } while (performance.now() - start < 12000);
    throw new Error(`Guest ${name} timed out, events ${JSON.stringify(seen.map(s=>[s.tab,s.busy,s.failed]))}`);
  }
  const reports = [];
  try {
    for (const [tab, workspace, previous] of [[701,"a","empty"],[702,"a","present"],[703,"b","empty"]]) {
      const name = String(tab);
      await act(tab,open(workspace,address(name)));
      reports.push(await check(name, previous));
    }
    if (!seen.some(state => state.tab === 701 && state.released)) throw new Error("Hidden guest not released");
    await refuse({kind:"browser",tab:701,action:{kind:"reload"}});
    await refuse({kind:"browser",tab:702,action:open("b",address("reuse"))});
    await refuse({kind:"browser",tab:702,action:open("b",address("reuse"),null)});
    await refuse({kind:"browser",tab:703,action:open("b",location.href,null)});
    await act(703,open("b",address("guards"),null));
    reports.push(await check("guards","present"));
    for (const tab of [702,703]) await act(tab,{kind:"close"});
    // An initial navigation can still be preparing when its owner closes.
    await Promise.all([
      act(704,open("c",`http://127.0.0.1:${port}/guest-ready?case=closing`)),
      act(705,open("c",address("survivor"))),
    ]);
    await act(704,{kind:"close"});
    reports.push(await check("survivor","empty"));
    await act(705,{kind:"close"});
    // A replacement can inherit its hidden predecessor's pending profile.
    const pending = `http://127.0.0.1:${port}/guest-ready?case=replaced`;
    await act(707,open("e",pending));
    await Promise.all([
      act(706,open("d",pending)),
      act(708,open("d",address("replacement"))),
    ]);
    reports.push(await check("replacement","empty"));
    // Either concurrent call may reach the native thread first. The
    // lowest hidden id is released, so 708 must survive both orderings.
    const evictions = seen.filter(state => state.released && (state.tab === 706 || state.tab === 707));
    if (evictions.length !== 1) throw new Error("Expected one guest eviction");
    for (const tab of [706,707,708]) await act(tab,{kind:"close"});
    window.popupHints = [];
    addEventListener("rsi-browser-open-requested",event=>{
      event.stopImmediatePropagation();
      window.popupHints.push(event.detail.url);
    },{capture:true});
    const input = document.querySelector(".rsi-browser-address");
    input.value = address("initial") + "&topic=示例&note=" + "x".repeat(3000);
    input.form.requestSubmit();
    reports.push(await check("initial","empty"));
    input.value = address("visible");
    input.form.requestSubmit();
    input.focus();
    input.select();
    reports.push(await check("visible","present"));
    const ready = new URL(input.value);
    if (ready.pathname !== "/guest-ready" || ready.searchParams.get("case") !== "visible") {
      throw new Error("Native redirect left the previous address visible");
    }
    if (document.querySelector(".rsi-browser-viewport iframe")) throw new Error("Unexpected workbench child frame");
    return {reports, hostRefusals:hosts.length,versionRefused:true,deviceInfo:true,released:701,replaced:evictions[0].tab};
  } finally {
    removeEventListener("rsi-browser", onGuest);
  }
}
