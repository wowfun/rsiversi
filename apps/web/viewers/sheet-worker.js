export function receiveSheet(parse) {
  return ({ data: { bytes, format } }) => {
    try {
      self.postMessage({ sheets: parse(bytes, format) });
    } catch (error) {
      self.postMessage({ error: ["large", "encoding"].includes(error?.message) ? error.message : "invalid" });
    }
  };
}
