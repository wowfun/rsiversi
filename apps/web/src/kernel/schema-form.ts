type Scalar = string | number | boolean;
export interface SchemaFormOptions {
  schema: unknown;
  value: Record<string, unknown>;
  onChange(path: readonly string[], value: Scalar | undefined): void;
}

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

/** A local, scalar subset of JSON Schema. Assemble off-document so a rejected form never partly mounts. */
export function mountSchemaForm(host: HTMLElement, options: SchemaFormOptions, generation: AbortSignal) {
  const doc = host.ownerDocument;
  let count = 0;
  let active = true;

  function group(schema: unknown, data: unknown, path: string[]): HTMLFieldSetElement {
    if (!record(schema) || "$ref" in schema || schema.type !== "object" || !record(schema.properties)) {
      throw new TypeError("Expected inline object properties");
    }
    const fields = doc.createElement("fieldset");
    fields.className = "rsi-schema-form";
    const title = typeof schema.title === "string" ? schema.title : path.at(-1);
    if (title) {
      const legend = doc.createElement("legend");
      legend.textContent = title;
      fields.append(legend);
    }
    if (typeof schema.description === "string") {
      const description = doc.createElement("p");
      description.textContent = schema.description;
      fields.append(description);
    }
    fields.disabled = schema.readOnly === true;
    const required = schema.required;
    for (const name in schema.properties) {
      if (!Object.hasOwn(schema.properties, name)) continue;
      if (path.length === 4) throw new RangeError("Form paths support up to four properties");
      const item = schema.properties[name];
      if (!record(item) || "$ref" in item) throw new TypeError("Expected an inline field schema");
      const key = [...path, name];
      const saved = record(data) && Object.hasOwn(data, name) ? data[name] : item.default;
      if (item.type === "object") {
        fields.append(group(item, saved, key));
        continue;
      }
      if (++count > 64) throw new RangeError("Forms support up to 64 controls");
      const label = doc.createElement("label");
      const caption = doc.createElement("span");
      caption.textContent = typeof item.title === "string" ? item.title : name;
      let input: HTMLInputElement | HTMLSelectElement;
      let read: () => Scalar | undefined;
      if (item.type === "string" && Array.isArray(item.enum)) {
        const select = doc.createElement("select");
        select.className = "rsi-select";
        for (const value of item.enum) {
          if (typeof value !== "string") throw new TypeError("Form choices must be strings");
          const option = doc.createElement("option");
          option.value = option.textContent = value;
          select.append(option);
        }
        select.value = typeof saved === "string" ? saved : "";
        input = select;
        read = () => select.value;
      } else {
        const control = doc.createElement("input");
        input = control;
        switch (item.type) {
          case "string":
            control.type = "text";
            control.className = "rsi-input";
            if (typeof saved === "string") control.value = saved;
            if (typeof item.minLength === "number") control.minLength = item.minLength;
            if (typeof item.maxLength === "number") control.maxLength = item.maxLength;
            read = () => control.value;
            break;
          case "number":
          case "integer": {
            const integer = item.type === "integer";
            control.type = "number";
            control.className = "rsi-input";
            control.step = integer ? "1" : "any";
            // The browser uses the minimum as the starting point for step validation.
            if (typeof item.minimum === "number") control.min = String(integer ? Math.ceil(item.minimum) : item.minimum);
            if (typeof item.maximum === "number") control.max = String(integer ? Math.floor(item.maximum) : item.maximum);
            if (typeof saved === "number") control.valueAsNumber = saved;
            read = () => control.value === "" ? undefined : control.valueAsNumber;
            break;
          }
          case "boolean":
            control.type = "checkbox";
            control.checked = saved === true;
            read = () => control.checked;
            break;
          default:
            throw new TypeError("Unsupported form field type");
        }
      }
      // JSON Schema requires a boolean to be present, not checked.
      input.required = item.type !== "boolean" && Array.isArray(required) && required.includes(name);
      input.disabled = item.readOnly === true;
      input.onchange = () => {
        if (active && !generation.aborted && !input.matches(":disabled") && input.reportValidity()) {
          options.onChange(key, read());
        }
      };
      label.append(caption, input);
      if (typeof item.description === "string") {
        const hint = doc.createElement("small");
        hint.textContent = item.description;
        label.append(hint);
      }
      fields.append(label);
    }
    return fields;
  }

  const root = group(options.schema, options.value, []);
  host.append(root);
  return () => {
    active = false;
    root.remove();
  };
}
