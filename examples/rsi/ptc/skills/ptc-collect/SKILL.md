---
name: ptc-collect
description: Read two local JSON files in parallel and report their sum in a read-only PTC session.
---

Use this tutorial only with an enforced read-only sandbox. Call `run_code`
with the description "Add the numbers in left.json and right.json" and
the following TypeScript.

```ts
const values = await Promise.all(["left.json", "right.json"].map(async path => {
  const file = await tools.file_read({path})
  if (file.is_error || file.value.has_more) throw new Error("Cannot read " + path)
  const {n}: {n: number} = JSON.parse(file.value.text)
  return n
}))
;({total: values[0] + values[1]})
```

Report the returned total. If a read fails, identify the affected file.
