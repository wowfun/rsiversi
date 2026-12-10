export type WorkbenchIcon =
  | "sidebar"
  | "more"
  | "apps-add"
  | "plus"
  | "add"
  | "arrow-up"
  | "settings"
  | "copy"
  | "eye"
  | "eye-off"
  | "search"
  | "search-sm"
  | "thumb-up"
  | "thumb-down"
  | "fork"
  | "plugins"
  | "back"
  | "folder"
  | "folder-open"
  | "edit"
  | "edit-sm"
  | "restore"
  | "refresh-sm"
  | "close"
  | "archive"
  | "pin"
  | "clock"
  | "light"
  | "dark"
  | "system"
  | "models"
  | "presets"
  | "remote"
  | "chevron-down"
  | "sliders"
  | "sign-out";

export type IconWeight = "regular" | "medium";

type SvgNodeSpec =
  | readonly ["path", string, Record<string, string>?]
  | readonly ["circle", number, number, number]
  | readonly ["rect", number, number, number, number, number?]
  | readonly ["ellipse", number, number, number, number];

interface IconDef {
  readonly viewBox: string;
  readonly fillOnly?: boolean;
  readonly strokeWidthRegular?: number;
  readonly strokeWidthMedium?: number;
  readonly nonScaling?: boolean;
  readonly nodes: readonly SvgNodeSpec[];
}

const NS = "http://www.w3.org/2000/svg";

const ICONS: Readonly<Record<WorkbenchIcon, IconDef>> = {
  light: {
    viewBox: "0 0 24 24",
    nodes: [
      ["circle", 12, 12, 4],
      ["path", "M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5"],
    ],
  },
  dark: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M20.5 14.2A9 9 0 0 1 9.8 3.5a9 9 0 1 0 10.7 10.7Z"]],
  },
  system: {
    viewBox: "0 0 24 24",
    nodes: [
      ["rect", 2.5, 4, 19, 13.5, 2],
      ["path", "M12 18v2.5m-4 0h8"],
    ],
  },
  models: {
    viewBox: "0 0 24 24",
    nodes: [
      ["ellipse", 12, 5.5, 8, 3],
      ["path", "M4 5.5v12c0 4 16 4 16 0v-12m-16 6c0 4 16 4 16 0"],
    ],
  },
  presets: {
    viewBox: "0 0 24 24",
    nodes: [
      ["circle", 12, 6, 2.5],
      ["circle", 6.5, 16.5, 2.5],
      ["circle", 17.5, 16.5, 2.5],
      ["path", "M10.4 8.2 7.8 14.2M13.6 8.2l2.6 6M9 16.5h6"],
    ],
  },
  "chevron-down": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.3,
    strokeWidthMedium: 1.6,
    nodes: [["path", "M4.5 6.25 8 9.75l3.5-3.5"]],
  },
  remote: {
    viewBox: "0 0 24 24",
    nodes: [
      ["rect", 6, 3, 12, 18, 2.5],
      ["path", "M10.5 17.5h3"],
    ],
  },
  clock: {
    viewBox: "0 0 24 24",
    nodes: [
      ["circle", 12, 12, 9],
      ["path", "M12 6.5V12l4 2.5"],
    ],
  },
  sidebar: {
    viewBox: "0 0 24 24",
    nodes: [
      ["rect", 3, 4, 18, 16, 3],
      ["path", "M9 4v16"],
    ],
  },
  "apps-add": {
    viewBox: "0 0 24 24",
    strokeWidthRegular: 1.35,
    strokeWidthMedium: 1.65,
    nodes: [
      ["rect", 3, 3, 7, 7, 2],
      ["rect", 14, 3, 7, 7, 2],
      ["rect", 3, 14, 7, 7, 2],
      ["path", "M14 17.5h7m-3.5-3.5v7"],
    ],
  },
  more: {
    viewBox: "0 0 24 24",
    fillOnly: true,
    nodes: [
      ["circle", 5, 12, 1.8],
      ["circle", 12, 12, 1.8],
      ["circle", 19, 12, 1.8],
    ],
  },
  folder: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M3 18V6a1 1 0 0 1 1-1h5l2 3h8a1 1 0 0 1 1 1v2M3 18l3-7h16l-3 8H4a1 1 0 0 1-1-1Z"]],
  },
  search: {
    viewBox: "0 0 24 24",
    nodes: [
      ["circle", 10.5, 10.5, 6.5],
      ["path", "m16 16 5 5"],
    ],
  },
  edit: {
    viewBox: "0 0 24 24",
    nodes: [["path", "m4 15-1 6 6-1L20 9a2 2 0 0 0-5-5Zm9-9 5 5M12 21h9"]],
  },
  restore: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M4 10a8 8 0 1 1 1 7M4 4v6h6"]],
  },
  archive: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M3 4h18v5H3zM5 9v11h14V9M9 13h6"]],
  },
  pin: {
    viewBox: "0 0 24 24",
    nodes: [["path", "m15 3 6 6-2 2-2-1-4 4v3l-2 2-6-6 2-2h3l4-4-1-2ZM8 16l-5 5"]],
  },
  plus: {
    viewBox: "0 0 24 24",
    nodes: [
      ["circle", 12, 12, 9],
      ["path", "M8 12h8m-4-4v8"],
    ],
  },
  add: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M5 12h14m-7-7v14"]],
  },
  "arrow-up": {
    viewBox: "0 0 24 24",
    nodes: [["path", "M12 20V4m-7 7 7-7 7 7"]],
  },
  settings: {
    viewBox: "0 0 24 24",
    nodes: [
      ["path", "M3 7h6m4 0h8M3 17h10m4 0h4"],
      ["circle", 11, 7, 2],
      ["circle", 15, 17, 2],
    ],
  },
  copy: {
    viewBox: "0 0 24 24",
    nodes: [
      ["rect", 8, 8, 12, 13, 2],
      ["path", "M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3"],
    ],
  },
  "thumb-up": {
    viewBox: "0 0 24 24",
    nodes: [["path", "M7 10H3v10h4zm0 0 5-7c1.4 0 2.4 1.3 2.1 2.6L13.5 9H19a2 2 0 0 1 2 2.4l-1.4 7a2 2 0 0 1-2 1.6h-7L7 18.5"]],
  },
  "thumb-down": {
    viewBox: "0 0 24 24",
    nodes: [["path", "M7 10H3v10h4zm0 0 5-7c1.4 0 2.4 1.3 2.1 2.6L13.5 9H19a2 2 0 0 1 2 2.4l-1.4 7a2 2 0 0 1-2 1.6h-7L7 18.5", { transform: "rotate(180 12 12)" }]],
  },
  fork: {
    viewBox: "0 0 24 24",
    nodes: [
      ["circle", 6, 5, 2],
      ["circle", 18, 5, 2],
      ["circle", 6, 19, 2],
      ["path", "M6 7v10m12-10c0 6-12 3-12 9"],
    ],
  },
  eye: {
    viewBox: "0 0 24 24",
    nodes: [
      ["path", "M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z"],
      ["circle", 12, 12, 3],
    ],
  },
  "eye-off": {
    viewBox: "0 0 24 24",
    nodes: [["path", "m3 3 18 18M9 5.5a12 12 0 0 1 3-.5c6.5 0 10 7 10 7a20 20 0 0 1-3 4M6 7.5A20 20 0 0 0 2 12s3.5 7 10 7c1.4 0 2.8-.3 4-.9"]],
  },
  plugins: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.25,
    strokeWidthMedium: 1.5,
    nonScaling: true,
    nodes: [
      ["path", "M7.84457 5.06199C11.6605 4.93876 14.7962 6.14848 14.8484 7.76397C14.8875 8.97461 13.1838 10.0696 10.7215 10.5942"],
      ["path", "M5.12742 8.07731C5.00419 4.26138 6.21391 1.12568 7.8294 1.07351C9.04004 1.03441 10.135 2.73808 10.6596 5.20037"],
      ["path", "M8.02457 10.6802C4.20865 10.8034 1.07294 9.5937 1.02077 7.97821C0.981678 6.76758 2.68535 5.67262 5.14763 5.14798"],
      ["path", "M10.7476 7.89535C10.8708 11.7113 9.66109 14.847 8.0456 14.8991C6.83496 14.9382 5.74 13.2346 5.21536 10.7723"],
    ],
  },
  back: {
    viewBox: "0 0 24 24",
    nodes: [["path", "m10 5-7 7 7 7M4 12h17"]],
  },
  "folder-open": {
    viewBox: "0 0 16 16",
    fillOnly: true,
    nodes: [
      ["path", "M2.55912 7.93683C2.67584 7.49906 3.0723 7.19446 3.52536 7.19446H13.6491C14.3061 7.19446 14.7846 7.81725 14.6153 8.45209L13.4411 12.856C13.3244 13.2938 12.9279 13.5984 12.4748 13.5984H2.35113C1.69411 13.5984 1.21562 12.9756 1.38489 12.3407L2.55912 7.93683Z", { opacity: "0.16" }],
      ["path", "M13.6491 6.69446C14.6346 6.69453 15.3522 7.62895 15.0983 8.58118L13.9245 12.9845C13.7494 13.6412 13.1539 14.0988 12.4743 14.0988H2.35126C1.36574 14.0988 0.648153 13.1643 0.902044 12.212L2.07587 7.80774C2.25102 7.15128 2.84567 6.69455 3.52509 6.69446H13.6491ZM3.52509 7.69446C3.29865 7.69455 3.10004 7.84674 3.04169 8.06555L1.86786 12.4698C1.78345 12.7872 2.02285 13.0988 2.35126 13.0988H12.4743C12.7007 13.0988 12.8992 12.9463 12.9577 12.7277L14.1325 8.32336C14.2171 8.00598 13.9776 7.69453 13.6491 7.69446H3.52509Z"],
      ["path", "M4.7666 1.90137C5.13227 1.90144 5.48571 2.03525 5.75977 2.27734L7.27246 3.61328C7.36379 3.69382 7.48174 3.73828 7.60352 3.73828H12.3994C13.2276 3.73841 13.8993 4.41005 13.8994 5.23828V6.7168C13.8183 6.70327 13.735 6.69436 13.6494 6.69434H12.8994V5.23828C12.8993 4.96233 12.6754 4.73841 12.3994 4.73828H7.60352C7.23781 4.73828 6.88446 4.60438 6.61035 4.3623L5.09766 3.02637C5.00636 2.94576 4.88838 2.90144 4.7666 2.90137H2.0498C1.77366 2.90137 1.5498 3.12523 1.5498 3.40137V9.78223L0.902344 12.2119C0.648452 13.1642 1.36604 14.0986 2.35156 14.0986H2.0498C1.2214 14.0986 0.549838 13.427 0.549805 12.5986V3.40137C0.549805 2.57294 1.22138 1.90137 2.0498 1.90137H4.7666Z"],
    ],
  },
  close: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.25,
    strokeWidthMedium: 1.5,
    nonScaling: true,
    nodes: [
      ["path", "M2.5 2.5L13.5 13.5"],
      ["path", "M13.5 2.5L2.5 13.5"],
    ],
  },
  "refresh-sm": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.25,
    strokeWidthMedium: 1.5,
    nonScaling: true,
    nodes: [
      ["path", "M14.5001 8C14.5 9.28552 14.1188 10.5422 13.4045 11.611C12.6903 12.6799 11.6752 13.5129 10.4875 14.0049C9.29982 14.4968 7.99295 14.6255 6.73212 14.3747C5.4713 14.124 4.31314 13.505 3.4041 12.596C2.49514 11.687 1.87614 10.5288 1.62537 9.26798C1.37459 8.00716 1.50331 6.70028 1.99525 5.51261C2.48719 4.32494 3.32025 3.30981 4.3891 2.59557C5.45795 1.88134 6.71458 1.50008 8.0001 1.5C9.9001 1.5 11.7001 2.3 13.0001 3.6L14.5001 5.1"],
      ["path", "M14.4999 1.5V5.1H10.8999"],
    ],
  },
  "edit-sm": {
    viewBox: "0 0 12 12",
    fillOnly: true,
    nodes: [["path", "M7.4553 1.01221C8.02829 0.676881 8.73746 0.676959 9.31048 1.01221C9.52928 1.14026 9.72631 1.34353 9.98255 1.59978C10.2388 1.85601 10.4421 2.05305 10.5701 2.27185C10.9053 2.84485 10.9054 3.55407 10.5701 4.12703C10.4421 4.34576 10.2387 4.54293 9.98255 4.7991L4.99422 9.78744C4.71024 10.0714 4.50494 10.2832 4.2488 10.4324C3.99266 10.5815 3.70709 10.6557 3.32001 10.7625L2.43268 11.0072C2.08118 11.1042 1.75876 11.1948 1.50071 11.2265C1.2387 11.2585 0.884455 11.2512 0.607798 10.9745C0.331166 10.6979 0.323805 10.3436 0.35587 10.0816C0.387501 9.82358 0.47815 9.50112 0.575111 9.14964L0.819864 8.26232C0.926638 7.87525 1.00083 7.58966 1.14992 7.33353C1.2991 7.07739 1.5109 6.87209 1.79489 6.58811L6.78322 1.59978C7.03941 1.34359 7.23656 1.14027 7.4553 1.01221ZM11.6568 11.13H5.6639L6.72503 10.0689H11.6568V11.13ZM2.54509 7.33831C2.22348 7.65993 2.13155 7.75784 2.06755 7.86768C2.0036 7.97757 1.96369 8.10606 1.84272 8.54454L1.59797 9.43187C1.5011 9.78304 1.44118 10.0065 1.4162 10.1653C1.57504 10.1404 1.79876 10.0814 2.15046 9.98436L3.03779 9.7396C3.47631 9.61863 3.60475 9.57874 3.71464 9.51478C3.82448 9.45077 3.92239 9.35885 4.24401 9.03723L8.04047 5.23998L6.34155 3.54106L2.54509 7.33831ZM8.77473 1.92824C8.53277 1.78664 8.233 1.78664 7.99104 1.92824C7.91987 1.97 7.83628 2.04713 7.53343 2.34998L7.09176 2.79085L8.79068 4.48977L9.23235 4.0489C9.53517 3.74608 9.61232 3.66245 9.65409 3.59128C9.79567 3.34935 9.79564 3.04954 9.65409 2.8076C9.61237 2.73635 9.53565 2.65329 9.23235 2.34998C8.92899 2.04662 8.84598 1.96995 8.77473 1.92824Z"]],
  },
  "search-sm": {
    viewBox: "0 0 14 14",
    fillOnly: true,
    nodes: [
      ["path", "M10.28 5.86536C10.28 3.41381 8.29245 1.42644 5.84094 1.42627C3.38929 1.42627 1.40186 3.4137 1.40186 5.86536C1.40203 8.31686 3.38939 10.3044 5.84094 10.3044C8.29234 10.3043 10.2799 8.31676 10.28 5.86536ZM11.4174 5.86536C11.4172 8.94498 8.92057 11.4416 5.84094 11.4418C2.76117 11.4418 0.263843 8.94509 0.263672 5.86536C0.263672 2.78548 2.76106 0.288086 5.84094 0.288086C8.92067 0.288258 11.4174 2.78559 11.4174 5.86536Z"],
      ["path", "M13.7372 12.9078L12.9323 13.7127L9.9732 10.7536L10.7781 9.94867L13.7372 12.9078Z"],
    ],
  },
  sliders: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.25,
    strokeWidthMedium: 1.5,
    nodes: [
      ["path", "M2 4.5h12M2 11.5h12M5.5 2.5v4M10.5 9.5v4"],
    ],
  },
  "sign-out": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.25,
    strokeWidthMedium: 1.5,
    nodes: [
      ["path", "M6 2.5H3.5a1 1 0 0 0-1 1v9a1 1 0 0 0 1 1H6"],
      ["path", "M10.5 11l3-3-3-3"],
      ["path", "M13.5 8H6.5"],
    ],
  },
};

export function icon(doc: Document, name: WorkbenchIcon, weight: IconWeight = "regular"): SVGSVGElement {
  const def = ICONS[name];
  const svg = doc.createElementNS(NS, "svg");
  svg.setAttribute("viewBox", def.viewBox);
  svg.setAttribute("class", "rsi-icon");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("data-icon", name);
  svg.setAttribute("data-weight", weight);
  if (def.fillOnly) {
    svg.setAttribute("fill", "currentColor");
    svg.setAttribute("stroke", "none");
  } else {
    const strokeWidth = weight === "medium"
      ? (def.strokeWidthMedium ?? 1.85)
      : (def.strokeWidthRegular ?? 1.55);
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", String(strokeWidth));
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
  }

  for (const spec of def.nodes) {
    let el: SVGElement;
    if (spec[0] === "path") {
      el = doc.createElementNS(NS, "path");
      el.setAttribute("d", spec[1]);
      if (spec[2]) {
        for (const [k, v] of Object.entries(spec[2])) el.setAttribute(k, v);
      }
    } else if (spec[0] === "circle") {
      el = doc.createElementNS(NS, "circle");
      el.setAttribute("cx", String(spec[1]));
      el.setAttribute("cy", String(spec[2]));
      el.setAttribute("r", String(spec[3]));
    } else if (spec[0] === "rect") {
      el = doc.createElementNS(NS, "rect");
      el.setAttribute("x", String(spec[1]));
      el.setAttribute("y", String(spec[2]));
      el.setAttribute("width", String(spec[3]));
      el.setAttribute("height", String(spec[4]));
      if (spec[5] !== undefined) el.setAttribute("rx", String(spec[5]));
    } else {
      el = doc.createElementNS(NS, "ellipse");
      el.setAttribute("cx", String(spec[1]));
      el.setAttribute("cy", String(spec[2]));
      el.setAttribute("rx", String(spec[3]));
      el.setAttribute("ry", String(spec[4]));
    }
    if (def.nonScaling) el.setAttribute("vector-effect", "non-scaling-stroke");
    svg.append(el);
  }
  return svg;
}
