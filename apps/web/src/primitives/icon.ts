export type WorkbenchIcon = keyof typeof ICONS;
export type IconWeight = "regular" | "medium";

type SvgNodeSpec =
  | readonly ["path", string, Record<string, string>?]
  | readonly ["circle", number, number, number, Record<string, string>?]
  | readonly ["rect", number, number, number, number, number?, Record<string, string>?]
  | readonly ["ellipse", number, number, number, number];

interface GradientSpec {
  readonly suffix: string;
  readonly x1: string;
  readonly y1: string;
  readonly x2: string;
  readonly y2: string;
  readonly stops: readonly (readonly [string, string?])[];
}

interface IconDef {
  readonly viewBox: string;
  readonly fillOnly?: boolean;
  readonly strokeWidthRegular?: number;
  readonly strokeWidthMedium?: number;
  readonly nonScaling?: boolean;
  readonly flat?: boolean;
  readonly gradients?: readonly GradientSpec[];
  readonly nodes: readonly SvgNodeSpec[];
}

const NS = "http://www.w3.org/2000/svg";

export interface Illustration extends IconDef {
  readonly name: string;
}

export const TERMINAL_ARTWORK: IconDef = {
  viewBox: "0 0 36 36",
  fillOnly: true,
  nodes: [
    ["path", "M10 11L16.606 17.606C16.6841 17.6841 16.6841 17.8107 16.606 17.8888L10 24.4948M20.1211 24.4946H26.8685",
      {fill:"none", stroke:"#679EFE", "stroke-width":"3.5"}],
  ],
};
let gradientUid = 0;

const shieldOutline: SvgNodeSpec = [
  "path", "M6.596 2.149a4 4 0 0 1 2.808 0L14 4v3.12c0 4.49-3.443 6.478-6 7.458C5.444 13.598 2 11.61 2 7.12V4Z",
  {"stroke-linejoin":"round"},
];

const outline = {
  viewBox: "0 0 16 16",
  strokeWidthRegular: 1,
  strokeWidthMedium: 1.3,
  nonScaling: true,
  flat: true,
};

function panel(divider: number): IconDef {
  return {
    ...outline,
    nodes: [
      ["rect", 1.5, 1.5, 13, 13, 1],
      ["path", `M${divider} 1.5V14.5`],
    ],
  };
}

const ICONS = {
  compass: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.25,
    nodes: [
      ["path", "M8 14C11.3137 14 14 11.3137 14 8C14 4.68629 11.3137 2 8 2C4.68629 2 2 4.68629 2 8C2 11.3137 4.68629 14 8 14Z"],
      ["path", "M10.6101 5.39014L8.99014 8.99014L5.39014 10.6101L7.01014 7.01014L10.6101 5.39014Z", {fill:"currentColor", stroke:"none"}],
    ],
  },
  split: panel(8),
  float: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M5 8H3v13h15v-2"], ["rect", 7, 3, 14, 13, 2]],
  },
  fullscreen: {
    viewBox: "0 0 16 16",
    fillOnly: true,
    nodes: [
      ["path", "M2.33203 10.4054V13.1681C2.33229 13.444 2.55605 13.6681 2.83203 13.6681H5.49512V14.6681H2.83203C2.00376 14.6681 1.33229 13.9963 1.33203 13.1681V10.4054H2.33203ZM14.6689 13.1681C14.6687 13.996 13.9968 14.6676 13.1689 14.6681H10.4951V13.6681H13.1689C13.4445 13.6676 13.6687 13.4437 13.6689 13.1681V10.4054H14.6689V13.1681ZM13.1689 1.33118C13.9969 1.33163 14.6688 2.00315 14.6689 2.83118V5.4054H13.6689V2.83118C13.6688 2.55544 13.4446 2.33162 13.1689 2.33118H10.4951V1.33118H13.1689ZM5.49512 2.33118H2.83203C2.55598 2.33118 2.33218 2.55516 2.33203 2.83118V5.4054H1.33203V2.83118C1.33218 2.00288 2.00369 1.33118 2.83203 1.33118H5.49512V2.33118Z"],
    ],
  },
  "exit-fullscreen": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.25,
    nodes: [
      ["path", "M9 2.5V6C9 6.26522 9.10536 6.51957 9.29289 6.70711C9.48043 6.89464 9.73478 7 10 7H13.5"],
      ["path", "M7 13.5V10C7 9.73478 6.89464 9.48043 6.70711 9.29289C6.51957 9.10536 6.26522 9 6 9H2.5"],
    ],
  },
  cube: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.25,
    nodes: [
      ["path", "M7.99998 2.5L12.9 5.2V10.8L7.99998 13.5L3.09998 10.8V5.2L7.99998 2.5Z"],
      ["path", "M3.09998 5.19995L7.99998 7.89995M7.99998 7.89995L12.9 5.19995M7.99998 7.89995V13.5"],
    ],
  },
  globe: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["circle", 8, 8, 6.09],
      ["path", "M2.35 8h11.3"],
      ["path", "M8 14.09C9.24 14.09 10.17 11.36 10.17 8S9.24 1.91 8 1.91S5.83 4.64 5.83 8S6.76 14.09 8 14.09Z"],
    ],
  },
  "guide-files": {
    viewBox: "0 0 36 36",
    fillOnly: true,
    nodes: [
      ["path", "M10.7603 27.922H24.6817C26.3441 27.922 27.1753 27.922 27.8102 27.5984C28.3687 27.3139 28.8228 26.8598 29.1074 26.3012C29.4309 25.6663 29.4309 24.8351 29.4309 23.1727V15.4936", {fill:"none", stroke:"#FFCD78", "stroke-width":"1.97886"}],
      ["path", "M13.1597 8.07812C13.4182 8.07818 13.6727 8.14336 13.8989 8.26855L16.7554 9.84961C16.9817 9.97485 17.2369 10.041 17.4956 10.041H26.106C26.9492 10.0412 27.6323 10.7251 27.6323 11.5684V24.5371C27.6323 25.3805 26.9483 26.0645 26.105 26.0645H8.09619C7.25281 26.0645 6.56884 25.3805 6.56885 24.5371V9.60449C6.56909 8.76133 7.25297 8.07812 8.09619 8.07812H13.1597ZM9.81592 14.5508V16.5293H24.3999V14.5508H9.81592Z", {fill:"#FFBC4D"}],
    ],
  },
  "guide-terminal": TERMINAL_ARTWORK,
  "guide-browser": {
    viewBox: "0 0 36 36",
    strokeWidthRegular: 2,
    strokeWidthMedium: 2,
    nodes: [
      ["path", "M17.9995 28.1465C23.6034 28.1465 28.1461 23.6038 28.1461 18C28.1461 12.3963 23.6034 7.85352 17.9995 7.85352C12.3958 7.85352 7.85303 12.3963 7.85303 18C7.85303 23.6038 12.3958 28.1465 17.9995 28.1465Z", {stroke:"#539CFA"}],
      ["path", "M8.57764 18H27.4211", {stroke:"#539CFA", "stroke-linecap":"square"}],
      ["path", "M17.999 28.1467C20.0576 28.1467 21.6228 23.6039 21.6228 18C21.6228 12.3963 20.0576 7.85352 17.999 7.85352", {stroke:"#539CFA"}],
      ["path", "M17.9992 28.1467C15.9407 28.1467 14.3755 23.6039 14.3755 18C14.3755 12.3963 15.9407 7.85352 17.9992 7.85352", {stroke:"#539CFA"}],
    ],
  },
  "guide-more": {
    viewBox: "0 0 22 22",
    strokeWidthRegular: 1.38181,
    strokeWidthMedium: 1.38181,
    nodes: [
      ["path", "M5.45873 5.04102H7.90157C8.57615 5.04102 9.123 5.58787 9.123 6.26244V8.70528C9.123 9.37986 8.57615 9.92671 7.90157 9.92671H5.45873C4.78415 9.92671 4.2373 9.37986 4.2373 8.70528V6.26244C4.2373 5.58787 4.78415 5.04102 5.45873 5.04102Z", {stroke:"#A6B2C7"}],
      ["path", "M5.45873 12.9805H7.90157C8.57615 12.9805 9.123 13.5273 9.123 14.2019V16.6447C9.123 17.3193 8.57615 17.8662 7.90157 17.8662H5.45873C4.78415 17.8662 4.2373 17.3193 4.2373 16.6447V14.2019C4.2373 13.5273 4.78415 12.9805 5.45873 12.9805Z", {stroke:"#A6B2C7"}],
      ["path", "M13.3992 12.9805H15.842C16.5166 12.9805 17.0634 13.5273 17.0634 14.2019V16.6447C17.0634 17.3193 16.5166 17.8662 15.842 17.8662H13.3992C12.7246 17.8662 12.1777 17.3193 12.1777 16.6447V14.2019C12.1777 13.5273 12.7246 12.9805 13.3992 12.9805Z", {stroke:"#A6B2C7"}],
      ["path", "M15.0692 3.86523V6.91879M15.0692 6.91879V9.97235M15.0692 6.91879H12.0156M15.0692 6.91879H18.1227", {stroke:"#A6B2C7"}],
    ],
  },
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
  shield: {
    ...outline,
    nodes: [shieldOutline],
  },
  "shield-check": {
    ...outline,
    nodes: [shieldOutline, ["path", "M5.085 8.138l2.1 2.099a.2.2 0 0 0 .291-.01l4.039-4.615"]],
  },
  "shield-write": {
    ...outline,
    nodes: [
      ["path", "M14 6.69V4L9.404 2.149a4 4 0 0 0-2.808 0L2 4v3.12c0 4.49 3.444 6.478 6 7.458a16 16 0 0 0 1.264-.543", {"stroke-linejoin":"round"}],
      ["path", "M5.5 6.5h5M5.5 10h3m1.879 3.478 3.851-5.239M12.5 13h3"],
    ],
  },
  "shield-auto": {
    ...outline,
    nodes: [
      shieldOutline,
      ["path", "M7.71 4.55Q8 4.15 8.29 4.55C8.61 6.16 9.49 7.04 11.1 7.36Q11.5 7.65 11.1 7.94C9.49 8.26 8.61 9.14 8.29 10.75Q8 11.15 7.71 10.75C7.39 9.14 6.51 8.26 4.9 7.94Q4.5 7.65 4.9 7.36C6.51 7.04 7.39 6.16 7.71 4.55Z", {fill:"currentColor",stroke:"none"}],
    ],
  },
  "shield-off": {
    ...outline,
    nodes: [
      ["path", "M4.78 2.88l1.816-.731a4 4 0 0 1 2.808 0L14 4v3.12c0 1.584-.429 2.857-1.096 3.884M2 4v3.12c0 4.49 3.444 6.478 6 7.458.968-.371 2.063-.887 3.05-1.628", {"stroke-linejoin":"round"}],
      ["path", "M2.5 2.5l11 11", {"stroke-linecap":"round"}],
    ],
  },
  "shield-alert": {
    ...outline,
    nodes: [shieldOutline, ["path", "M8 4.5V10m0 1v1"]],
  },
  models: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["ellipse", 7, 4, 5.5, 2],
      ["path", "M1.5 4v8c0 1.1 2.5 2 5.5 2h1.5M1.5 8c0 1.1 2.5 2 5.5 2h1.5M12.5 4v4"],
      ["path", "M12.3 10h.6l.6 1h1.1l.3.5-.5.9.5.9-.3.5h-1.1l-.6 1h-.6l-.6-1h-1.1l-.3-.5.5-.9-.5-.9.3-.5h1.1Z"],
    ],
  },
  presets: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["circle", 8, 3.68, 1.6],
      ["circle", 3.94, 11.34, 1.6],
      ["circle", 12.09, 11.34, 1.6],
      ["path", "M6.16 12.9a4.91 4.91 0 0 0 4.9-.8M9.18 3.56a4.91 4.91 0 0 1 3.64 4.65M5 4.38a4.91 4.91 0 0 0-1.74 5.45",
        {"stroke-width":"1.3", "stroke-linecap":"butt"}],
    ],
  },
  "open-external": {
    viewBox: "0 0 24 24",
    nodes: [["path", "M14 4h6v6m0-6L10 14M9 5H6a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2v-3"]],
  },
  "chevron-down": {
    ...outline,
    viewBox: "1 1 14 14",
    nodes: [["path", "M4 6L7.29289 9.29289C7.68342 9.68342 8.31658 9.68342 8.70711 9.29289L12 6"]],
  },
  "chevron-right": {
    ...outline,
    viewBox: "1 1 14 14",
    nodes: [["path", "M6 12L9.29289 8.70711C9.68342 8.31658 9.68342 7.68342 9.29289 7.29289L6 4"]],
  },
  trash: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.15,
    strokeWidthMedium: 1.45,
    nonScaling: true,
    nodes: [
      ["path", "M1.28149 3.88831H14.7187"],
      ["path", "M5.41602 3.88833V2.47962C5.41602 2.29282 5.52492 2.11366 5.71876 1.98157C5.9126 1.84948 6.17551 1.77527 6.44964 1.77527H9.55053C9.82466 1.77527 10.0876 1.84948 10.2814 1.98157C10.4753 2.11366 10.5842 2.29282 10.5842 2.47962V3.88833"],
      ["path", "M2.57349 3.88831L3.19366 13.2943C3.21937 13.5502 3.33952 13.7872 3.53065 13.9593C3.72178 14.1313 3.97016 14.2259 4.22729 14.2246H11.7728C12.0299 14.2259 12.2783 14.1313 12.4694 13.9593C12.6605 13.7872 12.7807 13.5502 12.8064 13.2943L13.4266 3.88831"],
      ["path", "M6.44946 6.98926V11.1238"],
      ["path", "M9.55054 6.98926V11.1238"],
    ],
  },
  "drag-dots": {
    viewBox: "0 0 8 14",
    fillOnly: true,
    nodes: [
      ["circle", 2, 3, 1],
      ["circle", 6, 3, 1],
      ["circle", 2, 7, 1],
      ["circle", 6, 7, 1],
      ["circle", 2, 11, 1],
      ["circle", 6, 11, 1],
    ],
  },
  "edit-outline": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.15,
    strokeWidthMedium: 1.45,
    nonScaling: true,
    nodes: [
      ["path", "M8.85596 2.19971H4.19971C3.09514 2.19971 2.19971 3.09514 2.19971 4.19971V11.8003C2.19971 12.9049 3.09514 13.8003 4.19971 13.8003H11.8003C12.9049 13.8003 13.8003 12.9049 13.8003 11.8003V7.89893"],
      ["path", "M7.7849 8.23878L13.888 2.13574"],
    ],
  },
  add: {
    ...outline,
    nodes: [
      ["path", "M8 2V14"],
      ["path", "M2 8H14"],
    ],
  },
  remote: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.35,
    strokeWidthMedium: 1.5,
    nonScaling: true,
    nodes: [
      ["rect", 3.48, 1.22, 9.04, 13.56, 2.7],
      ["path", "M6 12.36h4", {"stroke-width":"1.25", "stroke-linecap":"butt"}],
    ],
  },
  clock: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["circle", 8, 8, 6.5],
      ["path", "M8 4V8.5L11 10"],
    ],
  },
  list: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M4 6h1m4 0h11M4 12h1m4 0h11M4 18h1m4 0h11"]],
  },
  sidebar: panel(5.5),
  "apps-add": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nodes: [
      ["rect", 2.25, 2.25, 4, 4, 1],
      ["rect", 2.25, 9.75, 4, 4, 1],
      ["rect", 9.75, 9.75, 4, 4, 1],
      ["path", "M11.75 1.75v5M9.25 4.25h5"],
    ],
  },
  more: {
    viewBox: "0 0 24 24",
    fillOnly: true,
    nodes: [
      ["path", "M5 10.2a1.8 1.8 0 1 0 0 3.6 1.8 1.8 0 1 0 0-3.6Zm7 0a1.8 1.8 0 1 0 0 3.6 1.8 1.8 0 1 0 0-3.6Zm7 0a1.8 1.8 0 1 0 0 3.6 1.8 1.8 0 1 0 0-3.6Z"],
    ],
  },
  "file-diff": {
    viewBox: "0 0 24 24",
    nodes: [
      ["path", "M13 2.75H6.25a2 2 0 0 0-2 2v14.5a2 2 0 0 0 2 2h11.5a2 2 0 0 0 2-2V9.5L13 2.75V8a1.5 1.5 0 0 0 1.5 1.5h5.25M7.75 11h4m-2-2v4m-2 3.25h8.5"],
    ],
  },
  gauge: {
    viewBox: "0 0 24 24",
    nodes: [
      ["path", "M5 19a10 10 0 1 1 14 0M12 4v2M5 11h2m10 0h2M13.2 12.8 17 8"],
      ["circle", 12, 14, 1.5],
    ],
  },
  tokens: {
    viewBox: "0 0 24 24",
    nodes: [
      ["path", "M4 6a8 3.5 0 1 0 16 0 8 3.5 0 1 0-16 0v12a8 3.5 0 0 0 16 0V6M4 12a8 3.5 0 0 0 16 0"],
    ],
  },
  file: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8l-6-6v6h6M8 12h8m-8 4h5"]],
  },
  "file-plus": {
    viewBox: "0 0 24 24",
    nodes: [
      ["path", "M13 2.75H6A1.75 1.75 0 0 0 4.25 4.5v15A1.75 1.75 0 0 0 6 21.25h12a1.75 1.75 0 0 0 1.75-1.75V9.5L13 2.75V8a1.5 1.5 0 0 0 1.5 1.5h5.25M9 14.5h6m-3-3v6"],
    ],
  },
  "folder-plus": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["path", "M5.54492 2.06738C5.91034 2.06754 6.26318 2.20149 6.53711 2.44336L7.94043 3.68164V4.7998C7.71462 4.74105 7.50367 4.63139 7.32617 4.47461L5.87598 3.19238C5.78477 3.11185 5.66658 3.06754 5.54492 3.06738H2.94922C2.67322 3.06738 2.44946 3.29145 2.44922 3.56738V12.4326C2.44927 12.7087 2.67311 12.9326 2.94922 12.9326H12.9326C13.2086 12.9325 13.4326 12.7086 13.4326 12.4326V8.53613H14.4326V12.4326C14.4326 13.2609 13.7609 13.9325 12.9326 13.9326H2.94922C2.12083 13.9326 1.44927 13.261 1.44922 12.4326V3.56738C1.44946 2.73916 2.12094 2.06738 2.94922 2.06738H5.54492Z", { fill: "currentColor", stroke: "none" }],
      ["path", "M9.75977 4.50208H14.5509"],
      ["path", "M12.1492 6.89758L12.1492 2.10642"],
    ],
  },
  "new-chat": {
    ...outline,
    nodes: [
      ["path", "M2.37091 11.2501C1.58745 9.89288 1.32067 8.29835 1.61969 6.76006C1.91872 5.22177 2.76342 3.8433 3.99826 2.87846C5.2331 1.91362 6.77494 1.42737 8.33988 1.50925C9.90482 1.59113 11.3875 2.23562 12.5149 3.32406C13.6425 4.41269 14.3387 5.87206 14.4754 7.4334C14.612 8.99474 14.18 10.5529 13.2587 11.8209C12.3375 13.0888 10.9891 13.9813 9.46194 14.3337C8.18691 14.628 6.85895 14.5294 5.64989 14.0605C5.1712 13.8748 4.76962 13.4932 4.26534 13.3967C3.67413 13.2835 2.95257 13.5598 2.03794 14.3337"],
      ["path", "M8 5V11"],
      ["path", "M5 8H11"],
    ],
  },
  "triangle-right": {
    viewBox: "0 0 16 16",
    fillOnly: true,
    nodes: [
      ["path", "M5.5 4.5C5.5 4.40714 5.52586 4.31612 5.57467 4.23713C5.62349 4.15815 5.69334 4.09431 5.77639 4.05279C5.85945 4.01126 5.95242 3.99368 6.0449 4.00202C6.13738 4.01036 6.22572 4.04429 6.3 4.1L10.967 7.6C11.0291 7.64657 11.0795 7.70697 11.1142 7.77639C11.1489 7.84582 11.167 7.92238 11.167 8C11.167 8.07762 11.1489 8.15418 11.1142 8.22361C11.0795 8.29303 11.0291 8.35343 10.967 8.4L6.3 11.9C6.22572 11.9557 6.13738 11.9896 6.0449 11.998C5.95242 12.0063 5.85945 11.9887 5.77639 11.9472C5.69334 11.9057 5.62349 11.8419 5.57467 11.7629C5.52586 11.6839 5.5 11.5929 5.5 11.5V4.5Z"],
    ],
  },
  folder: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.2,
    strokeWidthMedium: 1.45,
    nonScaling: true,
    nodes: [
      ["path", "M1.50439 3.11059C1.50439 2.55831 1.95211 2.1106 2.50439 2.1106H5.43389C5.67773 2.1106 5.91318 2.19969 6.09593 2.36113L7.71649 3.79265C7.89924 3.95409 8.1347 4.04319 8.3785 4.04319H13.4958C14.0481 4.04319 14.4958 4.4909 14.4958 5.04319V12.8894C14.4958 13.4417 14.0481 13.8894 13.4958 13.8894H2.50439C1.95211 13.8894 1.50439 13.4417 1.50439 12.8894V4.04319V3.11059Z"],
      ["path", "M3.63501 7.66614H12.3647"],
    ],
  },
  search: {
    ...outline,
    nodes: [
      ["path", "M6.58727 11.8586C9.55061 11.8586 11.9529 9.45637 11.9529 6.49304C11.9529 3.5297 9.55061 1.12744 6.58727 1.12744C3.62394 1.12744 1.22168 3.5297 1.22168 6.49304C1.22168 9.45637 3.62394 11.8586 6.58727 11.8586Z"],
      ["path", "M10.2991 10.3933L14.7783 14.8725"],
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
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["path", "M9.96976 1.70572L13.1554 3.93629L10.9019 8.12317L11.5158 11.605L10.7192 12.7427L2.52767 7.00693L3.3243 5.86922L6.80612 5.25528L9.96976 1.70572Z"],
      ["path", "M6.05285 9.47511C6.27284 9.16094 6.70586 9.08458 7.02003 9.30457C7.3342 9.52455 7.41055 9.95757 7.19057 10.2717L3.98587 14.4708L3.21223 13.9291L6.05285 9.47511Z", { fill: "currentColor", stroke: "none" }],
    ],
  },
  "pin-fill": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["path", "M9.96976 1.70572L13.1554 3.93629L10.9019 8.12317L11.5158 11.605L10.7192 12.7427L2.52767 7.00693L3.3243 5.86922L6.80612 5.25528L9.96976 1.70572Z", { fill: "currentColor" }],
      ["path", "M6.05285 9.47511C6.27284 9.16094 6.70586 9.08458 7.02003 9.30457C7.3342 9.52455 7.41055 9.95757 7.19057 10.2717L3.98587 14.4708L3.21223 13.9291L6.05285 9.47511Z", { fill: "currentColor", stroke: "none" }],
    ],
  },
  plus: {
    viewBox: "0 0 24 24",
    nodes: [
      ["circle", 12, 12, 9],
      ["path", "M8 12h8m-4-4v8"],
    ],
  },
  "arrow-up": {
    viewBox: "0 0 24 24",
    nodes: [["path", "M12 20V4m-7 7 7-7 7 7"]],
  },
  settings: {
    viewBox: ".5 .5 15 15",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["path", "M8 9.75012C8.9665 9.75012 9.75 8.96662 9.75 8.00012C9.75 7.03362 8.9665 6.25012 8 6.25012C7.0335 6.25012 6.25 7.03362 6.25 8.00012C6.25 8.96662 7.0335 9.75012 8 9.75012Z"],
      ["path", "M13.0107 7.79377C12.9505 7.89401 12.9205 7.94413 12.9205 7.99951C12.9205 8.0549 12.9505 8.10502 13.0106 8.20528L13.9849 9.83006C14.045 9.93029 14.0751 9.9804 14.0751 10.0358C14.0751 10.0911 14.045 10.1413 13.9849 10.2415L13.0037 11.8777C12.9468 11.9726 12.9184 12.0201 12.8725 12.0461C12.8267 12.072 12.7713 12.072 12.6607 12.072H10.6704C10.5598 12.072 10.5045 12.072 10.4586 12.098C10.4128 12.1239 10.3843 12.1714 10.3274 12.2662L9.33825 13.9142C9.28133 14.009 9.25287 14.0564 9.20703 14.0823C9.16118 14.1083 9.10588 14.1083 8.99529 14.1083H7.00486C6.89426 14.1083 6.83896 14.1083 6.79312 14.0823C6.74727 14.0564 6.71881 14.009 6.6619 13.9142L5.67273 12.2662C5.61581 12.1714 5.58735 12.1239 5.54151 12.098C5.49566 12.072 5.44036 12.072 5.32977 12.072H3.33945C3.2288 12.072 3.17347 12.072 3.12761 12.0461C3.08176 12.0201 3.0533 11.9726 2.9964 11.8777L2.0152 10.2415C1.9551 10.1413 1.92505 10.0911 1.92505 10.0358C1.92505 9.9804 1.9551 9.93029 2.0152 9.83006L2.98951 8.20528C3.04963 8.10502 3.07969 8.0549 3.07969 7.99951C3.07968 7.94413 3.04961 7.89401 2.98946 7.79377L2.01529 6.17011C1.95514 6.06987 1.92507 6.01975 1.92507 5.96437C1.92506 5.90899 1.95512 5.85886 2.01524 5.7586L2.9964 4.1224C3.0533 4.0275 3.08176 3.98005 3.12761 3.95408C3.17347 3.92811 3.2288 3.92811 3.33945 3.92811H5.32977C5.44036 3.92811 5.49566 3.92811 5.54151 3.90216C5.58735 3.87621 5.61581 3.82879 5.67273 3.73397L6.6619 2.08599C6.71881 1.99116 6.74727 1.94375 6.79312 1.9178C6.83896 1.89185 6.89426 1.89185 7.00486 1.89185H8.99529C9.10588 1.89185 9.16118 1.89185 9.20703 1.9178C9.25287 1.94375 9.28133 1.99116 9.33825 2.08599L10.3274 3.73397C10.3843 3.82879 10.4128 3.87621 10.4586 3.90216C10.5045 3.92811 10.5598 3.92811 10.6704 3.92811H12.6607C12.7713 3.92811 12.8267 3.92811 12.8725 3.95408C12.9184 3.98005 12.9468 4.0275 13.0037 4.1224L13.9849 5.7586C14.045 5.85886 14.0751 5.90899 14.0751 5.96437C14.0751 6.01975 14.045 6.06987 13.9849 6.17011L13.0107 7.79377Z"],
    ],
  },
  check: {
    viewBox: "0 0 24 24",
    nodes: [["path", "m4 12 5 5L20 6"]],
  },
  alert: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["circle", 8, 8, 6.5],
      ["path", "M8 4.29v5.5m0 .92v1", {"stroke-linecap":"butt"}],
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
  activity: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M2 12h5l3-9 4 18 3-9h5"]],
  },
  grip: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M9 6v.4M9 12v.4M9 18v.4M15 6v.4M15 12v.4M15 18v.4"]],
  },
  team: {
    viewBox: "0 0 24 24",
    nodes: [
      ["circle", 9, 7, 3.25],
      ["path", "M2.5 20v-1.5a6.5 6.5 0 0 1 13 0V20M15 4a3.25 3.25 0 0 1 0 6.5m2 2a6.5 6.5 0 0 1 4.5 6.2V20"],
    ],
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
  keyboard: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M3 5h18a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1Zm3 4h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M6 12h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M8 15h8"]],
  },
  mail: {
    viewBox: "0 0 24 24",
    nodes: [["path", "M4 5h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM3 7l9 6 9-6"]],
  },
  "mail-open": {
    viewBox: "0 0 24 24",
    nodes: [["path", "m2 9 10-7 10 7v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2ZM2 9l10 6 10-6"]],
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
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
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
  play: {
    viewBox: "0 0 16 16", strokeWidthRegular: 1.4,
    nodes: [["path", "M4 2.5 13 8 4 13.5Z"]],
  },
  pause: {
    viewBox: "0 0 16 16", strokeWidthRegular: 1.8,
    nodes: [["path", "M5 3V13M11 3V13"]],
  },
  minimize: {
    viewBox: "0 0 16 16", strokeWidthRegular: 1.2,
    nodes: [["path", "M2 8H14"]],
  },
  maximize: {
    viewBox: "0 0 16 16", strokeWidthRegular: 1.2,
    nodes: [["rect", 2.5, 2.5, 11, 11, 1]],
  },
  close: {
    ...outline,
    nodes: [
      ["path", "M2.5 2.5L13.5 13.5"],
      ["path", "M13.5 2.5L2.5 13.5"],
    ],
  },
  "refresh-sm": {
    ...outline,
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
  terminal: {
    viewBox: "0 0 24 24",
    nodes: [["path", "m4 5 7 7-7 7M13 19h7"]],
  },
  sliders: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["path", "M1.5 5H8.5M11.5 5H14.5M1.5 11H4.5M7.5 11H14.5"],
      ["circle", 10, 5, 1.5],
      ["circle", 6, 11, 1.5],
    ],
  },
  "workspace-tree": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nodes: [
      ["path", "M14 12.05c0 .8-.65 1.45-1.46 1.45H3.46C2.65 13.5 2 12.85 2 12.05v-8.1c0-.8.65-1.45 1.46-1.45h2.4c.49 0 .94.24 1.21.65l.5.73c.27.4.73.65 1.21.65h3.76c.8 0 1.46.65 1.46 1.45v6.02Z"],
      ["path", "M8.7 8.1v3M11.2 8.1v3"],
    ],
  },
  "flat-list": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nodes: [
      ["path", "M6 3.5h7.5M6 8h7.5M6 12.5h7.5"],
      ["path", "M2.6 3.5h.01M2.6 8h.01M2.6 12.5h.01"],
    ],
  },
  "chevrons-up-down": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nodes: [
      ["path", "m5.1 6 2.9-2.9L10.9 6"],
      ["path", "m5.1 10 2.9 2.9 2.9-2.9"],
    ],
  },
  "archive-off": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nodes: [
      ["rect", 1.9, 2.1, 12.2, 3.4, 1.1],
      ["path", "M2.95 5.7v4.8a2.9 2.9 0 0 0 2.9 2.9h4.3a2.9 2.9 0 0 0 2.9-2.9V5.7"],
      ["path", "m2.2 1.3 11.6 12.8"],
    ],
  },
  queue: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nonScaling: true,
    nodes: [
      ["path", "M5 6.75H11"],
      ["path", "M5 9H8"],
      ["path", "M2.37067 11.2497C1.5872 9.89252 1.32042 8.29798 1.61945 6.7597C1.91847 5.22141 2.76317 3.84293 3.99801 2.87809C5.23285 1.91325 6.7747 1.427 8.33964 1.50888C9.90458 1.59076 11.3873 2.23526 12.5147 3.32369C13.6422 4.41232 14.3384 5.8717 14.4751 7.43304C14.6118 8.99438 14.1797 10.5525 13.2585 11.8205C12.3372 13.0885 10.9889 13.9809 9.4617 14.3334C8.18666 14.6277 6.8587 14.529 5.64964 14.0601C5.17095 13.8745 4.76937 13.4929 4.26509 13.3963C3.67389 13.2832 2.95232 13.5595 2.0377 14.3334"],
    ],
  },
  "archive-check": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.3,
    nodes: [
      ["rect", 1.9, 2.1, 12.2, 3.4, 1.1],
      ["path", "M2.95 5.7v4.8a2.9 2.9 0 0 0 2.9 2.9h4.3a2.9 2.9 0 0 0 2.9-2.9V5.7"],
      ["path", "m6 9.35 1.4 1.4 2.6-2.6"],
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
  "chevron-up": {
    ...outline,
    viewBox: "1 1 14 14",
    nodes: [["path", "M12 10L8.70711 6.70711C8.31658 6.31658 7.68342 6.31658 7.29289 6.70711L4 10"]],
  },
  "think-outline": {
    viewBox: ".75 .75 14.5 14.5",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.25,
    nonScaling: true,
    nodes: [
      ["path", "M10.2854 5.71481C12.9673 8.39663 14.1182 11.5938 12.8562 12.8559C11.5942 14.1179 8.39706 12.9669 5.71518 10.2851C3.03333 7.60323 1.88236 4.40608 3.14441 3.14403C4.40644 1.882 7.6036 3.03297 10.2854 5.71481Z"],
      ["path", "M10.2854 10.2851C7.6036 12.9669 4.40644 14.1179 3.14441 12.8559C1.88236 11.5938 3.03333 8.39663 5.71518 5.71481C8.39706 3.03297 11.5942 1.882 12.8562 3.14403C14.1182 4.40608 12.9673 7.60323 10.2854 10.2851Z"],
      ["path", "M8.86291 8.0002C8.86291 8.47549 8.47762 8.86087 8.00224 8.86087C7.52694 8.86087 7.1416 8.47549 7.1416 8.0002C7.1416 7.52485 7.52694 7.13953 8.00224 7.13953C8.47762 7.13953 8.86291 7.52485 8.86291 8.0002Z", {fill:"currentColor", stroke:"none"}],
    ],
  },
  "browse-outline": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.25,
    nonScaling: true,
    nodes: [
      ["path", "M4.9375 5.90295H11.0625"],
      ["path", "M4.9375 9.02991H8.27841"],
      ["path", "M12.5 1.32617C13.3039 1.32617 14 1.95171 14 2.77637V13.2246C13.9996 14.0489 13.3036 14.6738 12.5 14.6738H3.5C2.69637 14.6738 2.00042 14.0489 2 13.2246V2.77637C2 1.95171 2.69613 1.32617 3.5 1.32617H12.5ZM3.5 2.32617C3.1993 2.32617 3 2.55186 3 2.77637V13.2246C3.00044 13.4489 3.19963 13.6738 3.5 13.6738H12.5C12.8004 13.6738 12.9996 13.4489 13 13.2246V2.77637C13 2.55186 12.8007 2.32617 12.5 2.32617H3.5Z", {fill:"currentColor", stroke:"none"}],
    ],
  },
  "context-injection-outline": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.25,
    nonScaling: true,
    nodes: [
      ["path", "M5 2.5H3.5C3.23478 2.5 2.98043 2.60536 2.79289 2.79289C2.60536 2.98043 2.5 3.23478 2.5 3.5V13.5C2.5 13.7652 2.60536 14.0196 2.79289 14.2071C2.98043 14.3946 3.23478 14.5 3.5 14.5H12.5C12.7652 14.5 13.0196 14.3946 13.2071 14.2071C13.3946 14.0196 13.5 13.7652 13.5 13.5V3.5C13.5 3.23478 13.3946 2.98043 13.2071 2.79289C13.0196 2.60536 12.7652 2.5 12.5 2.5H11"],
      ["path", "M8 0.5V7.5"],
      ["path", "M5.5 5L8 7.5L10.5 5"],
      ["path", "M5.5 11H10.5"],
    ],
  },
  "agents-outline": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1,
    strokeWidthMedium: 1.25,
    nonScaling: true,
    nodes: [
      ["rect", 2.6, 3.35, 7.6, 5.4, 1.8],
      ["path", "M6.4 3.35V1.85"],
      ["circle", 5.05, 6.05, 0.65, { fill: "currentColor", stroke: "none" }],
      ["circle", 7.75, 6.05, 0.65, { fill: "currentColor", stroke: "none" }],
      ["path", "M2.15 13.85C2.15 11.45 4 10.45 6.4 10.45C8.8 10.45 10.65 11.45 10.65 13.85"],
      ["path", "M11.95 4.45H12.15C12.9 4.45 13.4 4.95 13.4 5.7V7.5C13.4 8.25 12.9 8.75 12.15 8.75H11.95"],
      ["path", "M11.9 10.95C13.05 11.3 13.8 12.2 13.85 13.85"],
    ],
  },
  "switcher-chevrons": {
    viewBox: "0 0 20 20",
    strokeWidthRegular: 1.5,
    strokeWidthMedium: 1.65,
    nodes: [
      ["path", "M5.99951 12.7L8.95546 14.9478C9.40011 15.2859 9.62244 15.455 9.87526 15.488C9.95774 15.4988 10.0413 15.4988 10.1238 15.488C10.3766 15.455 10.5989 15.2859 11.0436 14.9478L13.9995 12.7"],
      ["path", "M13.9995 7.7417L11.0436 5.49387C10.5989 5.15574 10.3766 4.98668 10.1238 4.95362C10.0413 4.94283 9.95775 4.94283 9.87527 4.95362C9.62245 4.98668 9.40012 5.15574 8.95547 5.49387L5.99952 7.7417"],
    ],
  },
  "activity-done": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.333,
    strokeWidthMedium: 1.5,
    nodes: [
      ["circle", 8, 8, 6.333],
      ["path", "M5.25 8.15L7.1 10L10.95 6.15"],
    ],
  },
  "activity-failed": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.333,
    strokeWidthMedium: 1.5,
    nodes: [["circle", 8, 8, 6.333], ["path", "M5.75 5.75L10.25 10.25M10.25 5.75L5.75 10.25"]],
  },
  "activity-canceled": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.333,
    strokeWidthMedium: 1.5,
    nodes: [["circle", 8, 8, 6.333], ["path", "M5.4 5.4L10.6 10.6"]],
  },
  "activity-inactive": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.333,
    strokeWidthMedium: 1.5,
    nodes: [["circle", 8, 8, 6.333], ["path", "M5.35 8H10.65"]],
  },
  "activity-waiting": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.333,
    strokeWidthMedium: 1.5,
    nodes: [
      ["circle", 8, 8, 6.333],
      ["path", "M8 4.75V8.15L10.35 9.55"],
    ],
  },
  "code-outline": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.25,
    strokeWidthMedium: 1.5,
    nodes: [
      ["path", "M5.5 5L2.5 8L5.5 11"],
      ["path", "M10.5 5L13.5 8L10.5 11"],
      ["path", "M9.2 3.5L6.8 12.5"],
    ],
  },
  "role-user": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.35,
    strokeWidthMedium: 1.5,
    nodes: [
      ["circle", 8, 5.25, 2.6],
      ["path", "M3.2 13.4c.7-2.2 2.5-3.4 4.8-3.4s4.1 1.2 4.8 3.4"],
    ],
  },
  question: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.2,
    strokeWidthMedium: 1.5,
    nodes: [
      ["circle", 8, 8, 6.5],
      ["path", "M5.97 5.95a2.05 2.05 0 0 1 4.07.38C10.04 8.1 8 8.03 8 9.28"],
      ["circle", 8, 11.55, 0.8, {fill:"currentColor", stroke:"none"}],
    ],
  },
  "role-info": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.4,
    strokeWidthMedium: 1.5,
    nodes: [
      ["circle", 8, 8, 6.5],
      ["circle", 8, 5.4, 0.85, {fill:"currentColor", stroke:"none"}],
      ["path", "M8 7.75v3.4", {"stroke-width":"1.7"}],
    ],
  },
  "role-sparkle": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.3,
    strokeWidthMedium: 1.5,
    nodes: [
      ["path", "M8 2.2 9.4 6.6 13.8 8 9.4 9.4 8 13.8 6.6 9.4 2.2 8 6.6 6.6Z"],
    ],
  },
  stop: {
    viewBox: "0 0 16 16",
    fillOnly: true,
    nodes: [["rect", 4, 4, 8, 8, 1.75]],
  },
  "paper-plane": {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.3,
    strokeWidthMedium: 1.5,
    nodes: [
      ["path", "M14.2 1.8 7.3 8.7"],
      ["path", "M14.2 1.8 9.7 14.2 7.3 8.7 1.8 6.3Z"],
    ],
  },
  wrap: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.3,
    strokeWidthMedium: 1.5,
    nodes: [
      ["path", "M2.5 4h11"],
      ["path", "M2.5 8h8.5a2 2 0 0 1 0 4H8.5"],
      ["path", "m10.2 10.3-1.7 1.7 1.7 1.7"],
      ["path", "M2.5 12h3.5"],
    ],
  },
  share: {
    viewBox: "0 0 16 16",
    strokeWidthRegular: 1.3,
    strokeWidthMedium: 1.5,
    nodes: [
      ["circle", 12, 3.5, 1.8],
      ["circle", 4, 8, 1.8],
      ["circle", 12, 12.5, 1.8],
      ["path", "M5.6 7.1 10.4 4.4"],
      ["path", "M5.6 8.9 10.4 11.6"],
    ],
  },
} satisfies Record<string, IconDef>;

const iconTemplates = new WeakMap<Document, Map<string, SVGSVGElement | null>>();

export function icon(doc: Document, glyph: WorkbenchIcon | Illustration, weight: IconWeight = "regular"): SVGSVGElement {
  if (typeof glyph !== "string") return draw(doc, glyph.name, glyph, weight);

  let templates = iconTemplates.get(doc);
  if (!templates) {
    templates = new Map();
    iconTemplates.set(doc, templates);
  }
  const key = weight === "regular" ? glyph : `${glyph}:${weight}`;
  const template = templates.get(key);
  if (template) return template.cloneNode(true) as SVGSVGElement;
  const svg = draw(doc, glyph, ICONS[glyph], weight);
  if (template === undefined) {
    templates.set(key, null);
  } else if (typeof svg.cloneNode === "function") {
    templates.set(key, svg);
    return svg.cloneNode(true) as SVGSVGElement;
  }
  return svg;
}

function strokePath(spec: SvgNodeSpec) {
  if (spec[0] === "path") return spec[2] ? null : spec[1];
  if (spec[0] === "circle" && !spec[4]) {
    const [, x, y, r] = spec;
    return `M${x - r} ${y}a${r} ${r} 0 1 0 ${r * 2} 0a${r} ${r} 0 1 0 ${-r * 2} 0Z`;
  }
  if (spec[0] !== "rect" || spec[6]) return null;
  const [, x, y, w, h, rx] = spec;
  if (!rx) return `M${x} ${y}h${w}v${h}h${-w}Z`;
  const r = Math.min(rx, w / 2, h / 2);
  return `M${x + r} ${y}h${w - 2 * r}a${r} ${r} 0 0 1 ${r} ${r}v${h - 2 * r}a${r} ${r} 0 0 1 ${-r} ${r}h${-(w - 2 * r)}a${r} ${r} 0 0 1 ${-r} ${-r}v${-(h - 2 * r)}a${r} ${r} 0 0 1 ${r} ${-r}Z`;
}

function draw(doc: Document, name: string, def: IconDef, weight: IconWeight) {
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
    if (!def.flat) {
      svg.setAttribute("stroke-linecap", "round");
      svg.setAttribute("stroke-linejoin", "round");
    }
  }

  const uid = def.gradients ? `rsi_art_${++gradientUid}_` : "";
  const applyAttrs = (el: SVGElement, attrs?: Record<string, string>) => {
    if (!attrs) return;
    for (const [k, v] of Object.entries(attrs)) {
      el.setAttribute(k, uid ? v.replace("{{uid}}", uid) : v);
    }
  };
  let path = "";
  function flushPath() {
    if (!path) return;
    const el = doc.createElementNS(NS, "path");
    el.setAttribute("d", path);
    if (def.nonScaling) el.setAttribute("vector-effect", "non-scaling-stroke");
    svg.append(el);
    path = "";
  }
  for (const spec of def.nodes) {
    const strokeSubpath = def.fillOnly ? null : strokePath(spec);
    if (strokeSubpath !== null) {
      if (path && !strokeSubpath.startsWith("M")) flushPath();
      path = path ? path + " " + strokeSubpath : strokeSubpath;
      continue;
    }
    flushPath();
    let el: SVGElement;
    if (spec[0] === "path") {
      el = doc.createElementNS(NS, "path");
      el.setAttribute("d", spec[1]);
      applyAttrs(el, spec[2]);
    } else if (spec[0] === "circle") {
      el = doc.createElementNS(NS, "circle");
      el.setAttribute("cx", String(spec[1]));
      el.setAttribute("cy", String(spec[2]));
      el.setAttribute("r", String(spec[3]));
      applyAttrs(el, spec[4]);
    } else if (spec[0] === "rect") {
      el = doc.createElementNS(NS, "rect");
      el.setAttribute("x", String(spec[1]));
      el.setAttribute("y", String(spec[2]));
      el.setAttribute("width", String(spec[3]));
      el.setAttribute("height", String(spec[4]));
      if (spec[5] !== undefined) el.setAttribute("rx", String(spec[5]));
      applyAttrs(el, spec[6]);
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
  flushPath();
  if (def.gradients) {
    const defs = doc.createElementNS(NS, "defs");
    for (const g of def.gradients) {
      const lg = doc.createElementNS(NS, "linearGradient");
      lg.setAttribute("id", uid + g.suffix);
      lg.setAttribute("x1", g.x1);
      lg.setAttribute("y1", g.y1);
      lg.setAttribute("x2", g.x2);
      lg.setAttribute("y2", g.y2);
      lg.setAttribute("gradientUnits", "userSpaceOnUse");
      for (const [color, offset] of g.stops) {
        const stop = doc.createElementNS(NS, "stop");
        stop.setAttribute("stop-color", color);
        if (offset) stop.setAttribute("offset", offset);
        lg.append(stop);
      }
      defs.append(lg);
    }
    svg.append(defs);
  }
  return svg;
}
