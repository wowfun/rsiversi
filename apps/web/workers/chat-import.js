import { conversations } from "./deepseek-export.js";

let run;
self.onmessage = async ({ data }) => {
  try {
    run ??= conversations(data);
    const { value } = await run.next(data);
    self.postMessage(value);
  } catch (error) {
    const reason = error.message;
    self.postMessage({ error: ["tooLarge", "version", "missing", "empty"].includes(reason) ? reason : "invalid" });
  }
};
