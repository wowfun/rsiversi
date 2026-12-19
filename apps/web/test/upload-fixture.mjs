import assert from "node:assert/strict";

export function mockUpload(t, respond) {
  const original = globalThis.XMLHttpRequest;
  t.after(() => {
    if (original) globalThis.XMLHttpRequest = original;
    else delete globalThis.XMLHttpRequest;
  });
  globalThis.XMLHttpRequest = class {
    upload = {};
    headers = {};
    open(method, url) {
      assert.equal(method, "POST");
      this.url = url;
    }
    setRequestHeader(name, value) { this.headers[name] = value; }
    async send(body) {
      const response = await respond(this.url, {headers:this.headers, body}, this);
      if (this.aborted) return;
      this.status = response.status;
      this.response = await response.json().catch(() => null);
      this.onload();
      this.onloadend();
    }
    abort() {
      this.aborted = true;
      this.onabort();
      this.onloadend();
    }
  };
}
