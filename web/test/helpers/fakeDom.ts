// why: the console takes no test dependencies, so component tests run React against this small stand-in
// for a browser document. It keeps a tree, attributes, events, and focus, and it records every read of a
// layout measurement and every inline style write, which is what the typing tests assert on.

type Listener = (ev: FakeEvent) => void;

interface ListenerEntry {
  readonly type: string;
  readonly fn: Listener;
  readonly capture: boolean;
}

export class FakeEvent {
  readonly type: string;
  readonly bubbles: boolean;
  readonly cancelable: boolean;
  readonly timeStamp: number;
  readonly isTrusted = true;
  target: FakeNode | null = null;
  currentTarget: FakeNode | FakeWindow | null = null;
  eventPhase = 0;
  defaultPrevented = false;
  propagationStopped = false;
  /** True once a listener asked that no later listener hear the event, not even one on the same object. */
  immediatePropagationStopped = false;
  [extra: string]: unknown;

  constructor(type: string, init: Readonly<Record<string, unknown>> = {}) {
    this.type = type;
    this.bubbles = init["bubbles"] !== false;
    this.cancelable = init["cancelable"] !== false;
    this.timeStamp = performance.now();
    for (const [key, value] of Object.entries(init)) {
      if (key !== "bubbles" && key !== "cancelable") {
        this[key] = value;
      }
    }
  }

  preventDefault(): void {
    if (this.cancelable) {
      this.defaultPrevented = true;
    }
  }

  stopPropagation(): void {
    this.propagationStopped = true;
  }

  stopImmediatePropagation(): void {
    this.propagationStopped = true;
    this.immediatePropagationStopped = true;
  }
}

function callListeners(
  owner: { readonly listeners: ListenerEntry[] },
  ev: FakeEvent,
  phase: "capture" | "bubble" | "target",
): void {
  for (const entry of owner.listeners.slice()) {
    if (ev.immediatePropagationStopped) {
      return;
    }
    if (entry.type !== ev.type) {
      continue;
    }
    if (phase === "capture" && !entry.capture) {
      continue;
    }
    if (phase === "bubble" && entry.capture) {
      continue;
    }
    entry.fn(ev);
  }
}

function addListener(
  owner: { readonly listeners: ListenerEntry[] },
  type: string,
  fn: Listener,
  opts?: boolean | { readonly capture?: boolean },
): void {
  const capture = typeof opts === "boolean" ? opts : opts?.capture === true;
  if (!owner.listeners.some((l) => l.type === type && l.fn === fn && l.capture === capture)) {
    owner.listeners.push({ type, fn, capture });
  }
}

function removeListener(
  owner: { listeners: ListenerEntry[] },
  type: string,
  fn: Listener,
  opts?: boolean | { readonly capture?: boolean },
): void {
  const capture = typeof opts === "boolean" ? opts : opts?.capture === true;
  owner.listeners = owner.listeners.filter(
    (l) => !(l.type === type && l.fn === fn && l.capture === capture),
  );
}

export class FakeNode {
  readonly nodeType: number;
  readonly nodeName: string;
  ownerDocument: FakeDocument | null;
  parentNode: FakeNode | null = null;
  childNodes: FakeNode[] = [];
  listeners: ListenerEntry[] = [];

  constructor(nodeType: number, nodeName: string, ownerDocument: FakeDocument | null) {
    this.nodeType = nodeType;
    this.nodeName = nodeName;
    this.ownerDocument = ownerDocument;
  }

  get firstChild(): FakeNode | null {
    return this.childNodes[0] ?? null;
  }

  get lastChild(): FakeNode | null {
    return this.childNodes[this.childNodes.length - 1] ?? null;
  }

  get nextSibling(): FakeNode | null {
    const siblings = this.parentNode?.childNodes;
    return siblings ? (siblings[siblings.indexOf(this) + 1] ?? null) : null;
  }

  get previousSibling(): FakeNode | null {
    const siblings = this.parentNode?.childNodes;
    return siblings ? (siblings[siblings.indexOf(this) - 1] ?? null) : null;
  }

  get parentElement(): FakeElement | null {
    return this.parentNode instanceof FakeElement ? this.parentNode : null;
  }

  get isConnected(): boolean {
    return this.getRootNode().nodeType === 9;
  }

  appendChild<T extends FakeNode>(child: T): T {
    return this.insertBefore(child, null);
  }

  insertBefore<T extends FakeNode>(child: T, before: FakeNode | null): T {
    child.parentNode?.removeChild(child);
    const at = before ? this.childNodes.indexOf(before) : -1;
    if (before && at === -1) {
      throw new Error("insertBefore: the reference node is not a child of this node");
    }
    if (at === -1) {
      this.childNodes.push(child);
    } else {
      this.childNodes.splice(at, 0, child);
    }
    child.parentNode = this;
    return child;
  }

  removeChild<T extends FakeNode>(child: T): T {
    const at = this.childNodes.indexOf(child);
    if (at === -1) {
      throw new Error("removeChild: the node is not a child of this node");
    }
    this.childNodes.splice(at, 1);
    child.parentNode = null;
    const doc = this.nodeType === 9 ? (this as unknown as FakeDocument) : this.ownerDocument;
    // a removed node cannot keep the focus; `contains` is true for the node itself too
    if (doc?.activeElement && child.contains(doc.activeElement)) {
      doc.activeElement = null;
    }
    return child;
  }

  remove(): void {
    this.parentNode?.removeChild(this);
  }

  contains(other: FakeNode | null): boolean {
    let cur = other;
    while (cur) {
      if (cur === this) {
        return true;
      }
      cur = cur.parentNode;
    }
    return false;
  }

  getRootNode(): FakeNode {
    let top = this.parentNode;
    if (!top) {
      return this;
    }
    while (top.parentNode) {
      top = top.parentNode;
    }
    return top;
  }

  get textContent(): string {
    return this.childNodes.map((c) => c.textContent).join("");
  }

  set textContent(value: string) {
    for (const child of this.childNodes) {
      child.parentNode = null;
    }
    this.childNodes = [];
    if (value !== "" && this.ownerDocument) {
      this.appendChild(this.ownerDocument.createTextNode(value));
    }
  }

  addEventListener(type: string, fn: Listener, opts?: boolean | { readonly capture?: boolean }): void {
    addListener(this, type, fn, opts);
  }

  removeEventListener(type: string, fn: Listener, opts?: boolean | { readonly capture?: boolean }): void {
    removeListener(this, type, fn, opts);
  }

  /** Sends an event down to this node and back up, as a browser does. Returns false when a listener cancelled it. */
  dispatchEvent(ev: FakeEvent): boolean {
    ev.target = this;
    const path: FakeNode[] = [];
    let cur: FakeNode | null = this.parentNode;
    while (cur) {
      path.push(cur);
      cur = cur.parentNode;
    }
    const top = path[path.length - 1] ?? this;
    const win = top.nodeType === 9 ? (top as unknown as FakeDocument).defaultView : null;
    if (win) {
      ev.currentTarget = win;
      ev.eventPhase = 1;
      callListeners(win, ev, "capture");
    }
    for (let i = path.length - 1; i >= 0 && !ev.propagationStopped; i -= 1) {
      ev.currentTarget = path[i]!;
      ev.eventPhase = 1;
      callListeners(path[i]!, ev, "capture");
    }
    if (!ev.propagationStopped) {
      ev.currentTarget = this;
      ev.eventPhase = 2;
      callListeners(this, ev, "target");
    }
    if (ev.bubbles) {
      for (let i = 0; i < path.length && !ev.propagationStopped; i += 1) {
        ev.currentTarget = path[i]!;
        ev.eventPhase = 3;
        callListeners(path[i]!, ev, "bubble");
      }
      if (win && !ev.propagationStopped) {
        ev.currentTarget = win;
        ev.eventPhase = 3;
        callListeners(win, ev, "bubble");
      }
    }
    ev.currentTarget = null;
    ev.eventPhase = 0;
    return !ev.defaultPrevented;
  }
}

export class FakeText extends FakeNode {
  nodeValue: string;

  constructor(text: string, ownerDocument: FakeDocument, comment = false) {
    super(comment ? 8 : 3, comment ? "#comment" : "#text", ownerDocument);
    this.nodeValue = text;
  }

  get data(): string {
    return this.nodeValue;
  }

  set data(value: string) {
    this.nodeValue = value;
  }

  override get textContent(): string {
    return this.nodeType === 3 ? this.nodeValue : "";
  }

  override set textContent(value: string) {
    this.nodeValue = value;
  }
}

/** One written inline style, in the order the page wrote them. */
export interface StyleWrite {
  readonly property: string;
  readonly value: string;
}

function createStyle(writes: StyleWrite[]): Record<string, unknown> {
  const values: Record<string, unknown> = {
    setProperty(property: string, value: string) {
      writes.push({ property, value: String(value) });
      values[property] = String(value);
    },
    removeProperty(property: string) {
      writes.push({ property, value: "" });
      delete values[property];
    },
    getPropertyValue(property: string) {
      const value = values[property];
      return typeof value === "string" ? value : "";
    },
  };
  return new Proxy(values, {
    set(target, property, value) {
      if (typeof property === "string") {
        writes.push({ property, value: String(value) });
      }
      return Reflect.set(target, property, value);
    },
  });
}

interface Compound {
  readonly tag: string | null;
  readonly id: string | null;
  readonly classes: readonly string[];
  readonly attrs: readonly { readonly name: string; readonly value: string | null }[];
}

interface ComplexSelector {
  /** Rightmost compound first. A part's combinator says how it joins the next part, which is on its ancestor side. */
  readonly parts: readonly { readonly compound: Compound; readonly combinator: " " | ">" | null }[];
}

function parseCompound(src: string): Compound {
  let tag: string | null = null;
  let id: string | null = null;
  const classes: string[] = [];
  const attrs: { name: string; value: string | null }[] = [];
  const re = /^(?:(\*|[a-zA-Z][\w-]*)|\.([\w-]+)|#([\w-]+)|\[([\w-]+)(?:=(?:"([^"]*)"|'([^']*)'|([^\]]*)))?\])/;
  let rest = src;
  while (rest.length > 0) {
    const m = re.exec(rest);
    if (!m) {
      throw new Error(`The test document does not understand the selector "${src}"`);
    }
    if (m[1] !== undefined) {
      tag = m[1] === "*" ? null : m[1].toLowerCase();
    } else if (m[2] !== undefined) {
      classes.push(m[2]);
    } else if (m[3] !== undefined) {
      id = m[3];
    } else if (m[4] !== undefined) {
      attrs.push({ name: m[4], value: m[5] ?? m[6] ?? m[7] ?? null });
    }
    rest = rest.slice(m[0].length);
  }
  return { tag, id, classes, attrs };
}

function parseSelectorList(selector: string): ComplexSelector[] {
  return selector.split(",").map((raw) => {
    const tokens = raw
      .trim()
      .replace(/\s*>\s*/g, " > ")
      .split(/\s+/)
      .filter((t) => t.length > 0);
    const parts: { compound: Compound; combinator: " " | ">" | null }[] = [];
    let pending: " " | ">" | null = null;
    for (const token of tokens) {
      if (token === ">") {
        pending = ">";
        continue;
      }
      parts.push({ compound: parseCompound(token), combinator: parts.length === 0 ? null : (pending ?? " ") });
      pending = null;
    }
    // each part says how it joins the part to its left; reversed, matching starts at the element itself
    return { parts: parts.reverse() };
  });
}

function matchesCompound(el: FakeElement, c: Compound): boolean {
  if (c.tag !== null && el.localName !== c.tag) {
    return false;
  }
  if (c.id !== null && el.getAttribute("id") !== c.id) {
    return false;
  }
  if (c.classes.length > 0) {
    const have = (el.getAttribute("class") ?? "").split(/\s+/);
    if (!c.classes.every((name) => have.includes(name))) {
      return false;
    }
  }
  return c.attrs.every((a) =>
    a.value === null ? el.hasAttribute(a.name) : el.getAttribute(a.name) === a.value,
  );
}

function matchesComplex(el: FakeElement, sel: ComplexSelector, at = 0): boolean {
  const part = sel.parts[at];
  if (!part) {
    return true;
  }
  if (!matchesCompound(el, part.compound)) {
    return false;
  }
  if (at === sel.parts.length - 1) {
    return true;
  }
  // `part.combinator` says how this element relates to the next (ancestor-side) compound
  let up = el.parentElement;
  if (part.combinator === ">") {
    return up !== null && matchesComplex(up, sel, at + 1);
  }
  while (up) {
    if (matchesComplex(up, sel, at + 1)) {
      return true;
    }
    up = up.parentElement;
  }
  return false;
}

/** A measurement the page asked the document for; in a browser each one can force layout. */
export type LayoutRead =
  | "scrollHeight"
  | "scrollWidth"
  | "clientHeight"
  | "clientWidth"
  | "offsetHeight"
  | "offsetWidth"
  | "getBoundingClientRect";

export class FakeElement extends FakeNode {
  readonly tagName: string;
  readonly localName: string;
  readonly namespaceURI: string;
  readonly attributes = new Map<string, string>();
  /** Every inline style the page wrote on this element. */
  readonly styleWrites: StyleWrite[] = [];
  /** Every layout measurement the page read from this element. */
  readonly layoutReads: LayoutRead[] = [];
  readonly style: Record<string, unknown>;
  /** Sizes a test may set, returned by the measurement getters. */
  metrics = { scrollHeight: 0, scrollWidth: 0, clientHeight: 0, clientWidth: 0, offsetHeight: 0, offsetWidth: 0 };
  scrollTop = 0;
  scrollLeft = 0;
  [extra: string]: unknown;

  constructor(tag: string, ownerDocument: FakeDocument, namespaceURI = "http://www.w3.org/1999/xhtml") {
    super(1, namespaceURI === "http://www.w3.org/1999/xhtml" ? tag.toUpperCase() : tag, ownerDocument);
    this.tagName = this.nodeName;
    this.localName = tag.toLowerCase();
    this.namespaceURI = namespaceURI;
    this.style = createStyle(this.styleWrites);
  }

  get scrollHeight(): number {
    this.layoutReads.push("scrollHeight");
    return this.metrics.scrollHeight;
  }

  get scrollWidth(): number {
    this.layoutReads.push("scrollWidth");
    return this.metrics.scrollWidth;
  }

  get clientHeight(): number {
    this.layoutReads.push("clientHeight");
    return this.metrics.clientHeight;
  }

  get clientWidth(): number {
    this.layoutReads.push("clientWidth");
    return this.metrics.clientWidth;
  }

  get offsetHeight(): number {
    this.layoutReads.push("offsetHeight");
    return this.metrics.offsetHeight;
  }

  get offsetWidth(): number {
    this.layoutReads.push("offsetWidth");
    return this.metrics.offsetWidth;
  }

  getBoundingClientRect(): Readonly<Record<string, number>> {
    this.layoutReads.push("getBoundingClientRect");
    const { offsetWidth: width, offsetHeight: height } = this.metrics;
    return { x: 0, y: 0, top: 0, left: 0, right: width, bottom: height, width, height };
  }

  setAttribute(name: string, value: unknown): void {
    this.attributes.set(name, String(value));
  }

  setAttributeNS(_ns: string | null, name: string, value: unknown): void {
    this.attributes.set(name, String(value));
  }

  getAttribute(name: string): string | null {
    return this.attributes.get(name) ?? null;
  }

  hasAttribute(name: string): boolean {
    return this.attributes.has(name);
  }

  removeAttribute(name: string): void {
    this.attributes.delete(name);
  }

  removeAttributeNS(_ns: string | null, name: string): void {
    this.attributes.delete(name);
  }

  get id(): string {
    return this.getAttribute("id") ?? "";
  }

  set id(value: string) {
    this.setAttribute("id", value);
  }

  get className(): string {
    return this.getAttribute("class") ?? "";
  }

  set className(value: string) {
    this.setAttribute("class", value);
  }

  get disabled(): boolean {
    return this.hasAttribute("disabled");
  }

  get placeholder(): string {
    return this.getAttribute("placeholder") ?? "";
  }

  /** `data-*` attributes by their camel-cased names, as in a browser. */
  get dataset(): Record<string, string | undefined> {
    const attr = (key: string) => `data-${key.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}`;
    return new Proxy<Record<string, string | undefined>>(
      {},
      {
        get: (_target, key) => (typeof key === "string" ? (this.getAttribute(attr(key)) ?? undefined) : undefined),
        set: (_target, key, value) => {
          if (typeof key === "string") {
            this.setAttribute(attr(key), value);
          }
          return true;
        },
        deleteProperty: (_target, key) => {
          if (typeof key === "string") {
            this.removeAttribute(attr(key));
          }
          return true;
        },
      },
    );
  }

  get children(): FakeElement[] {
    return this.childNodes.filter((c): c is FakeElement => c instanceof FakeElement);
  }

  get innerHTML(): string {
    return typeof this["rawHtml"] === "string" ? this["rawHtml"] : "";
  }

  set innerHTML(value: string) {
    this.textContent = "";
    this["rawHtml"] = value;
  }

  focus(): void {
    const doc = this.ownerDocument;
    if (!doc || doc.activeElement === this || this.disabled) {
      return;
    }
    const previous = doc.activeElement;
    doc.activeElement = this;
    previous?.dispatchEvent(new FakeEvent("focusout", { relatedTarget: this }));
    this.dispatchEvent(new FakeEvent("focusin", { relatedTarget: previous }));
  }

  blur(): void {
    const doc = this.ownerDocument;
    if (doc && doc.activeElement === this) {
      doc.activeElement = null;
      this.dispatchEvent(new FakeEvent("focusout", { relatedTarget: null }));
    }
  }

  click(): void {
    if (!this.disabled) {
      this.dispatchEvent(new FakeEvent("click", { button: 0, detail: 1 }));
    }
  }

  scrollIntoView(): void {}

  scrollTo(): void {}

  scrollBy(): void {}

  matches(selector: string): boolean {
    return parseSelectorList(selector).some((sel) => matchesComplex(this, sel));
  }

  closest(selector: string): FakeElement | null {
    if (this.matches(selector)) {
      return this;
    }
    return this.parentElement?.closest(selector) ?? null;
  }

  querySelectorAll(selector: string): FakeElement[] {
    const list = parseSelectorList(selector);
    const out: FakeElement[] = [];
    const walk = (node: FakeNode) => {
      for (const child of node.childNodes) {
        if (child instanceof FakeElement) {
          if (list.some((sel) => matchesComplex(child, sel))) {
            out.push(child);
          }
          walk(child);
        }
      }
    };
    walk(this);
    return out;
  }

  querySelector(selector: string): FakeElement | null {
    return this.querySelectorAll(selector)[0] ?? null;
  }
}

/** A text box. Its value lives on the prototype, as in a browser, so React can watch it the same way. */
export class FakeTextControl extends FakeElement {
  rawValue = "";
  dirty = false;
  selectionStart = 0;
  selectionEnd = 0;

  get value(): string {
    return this.rawValue;
  }

  set value(next: string) {
    this.dirty = true;
    this.rawValue = String(next);
    this.selectionStart = this.rawValue.length;
    this.selectionEnd = this.rawValue.length;
  }

  get defaultValue(): string {
    return this.localName === "textarea" ? this.textContent : (this.getAttribute("value") ?? "");
  }

  set defaultValue(next: string) {
    if (this.localName === "textarea") {
      this.textContent = String(next);
    } else {
      this.setAttribute("value", next);
    }
    if (!this.dirty) {
      this.rawValue = String(next);
    }
  }

  get type(): string {
    return this.localName === "textarea" ? "textarea" : (this.getAttribute("type") ?? "text");
  }

  set type(next: string) {
    this.setAttribute("type", next);
  }

  setSelectionRange(start: number, end: number): void {
    this.selectionStart = start;
    this.selectionEnd = end;
  }

  select(): void {
    this.setSelectionRange(0, this.rawValue.length);
  }
}

export class FakeIFrameElement extends FakeElement {}

/** One choice of a drop-down list. */
export class FakeOptionElement extends FakeElement {
  selected = false;

  get value(): string {
    return this.getAttribute("value") ?? this.textContent;
  }

  set value(next: string) {
    this.setAttribute("value", next);
  }
}

/**
 * A drop-down list. Its choice lives on its options, as in a browser, so React can set it and a test can
 * change it the way a person does.
 */
export class FakeSelectElement extends FakeElement {
  multiple = false;

  get options(): FakeOptionElement[] {
    return this.querySelectorAll("option").filter(
      (el): el is FakeOptionElement => el instanceof FakeOptionElement,
    );
  }

  get value(): string {
    const options = this.options;
    // why: with nothing chosen a browser shows the first choice that can be picked
    const shown = options.find((o) => o.selected) ?? options.find((o) => !o.disabled);
    return shown ? shown.value : "";
  }

  set value(next: string) {
    for (const option of this.options) {
      option.selected = option.value === String(next);
    }
  }
}

class FakeStorage {
  private readonly items = new Map<string, string>();

  get length(): number {
    return this.items.size;
  }

  getItem(key: string): string | null {
    return this.items.get(key) ?? null;
  }

  setItem(key: string, value: string): void {
    this.items.set(key, String(value));
  }

  removeItem(key: string): void {
    this.items.delete(key);
  }

  clear(): void {
    this.items.clear();
  }

  key(index: number): string | null {
    return Array.from(this.items.keys())[index] ?? null;
  }
}

class FakeObserver {
  observe(): void {}

  unobserve(): void {}

  disconnect(): void {}

  takeRecords(): unknown[] {
    return [];
  }
}

export class FakeDocument extends FakeNode {
  readonly documentElement: FakeElement;
  readonly head: FakeElement;
  readonly body: FakeElement;
  defaultView: FakeWindow | null = null;
  activeElement: FakeElement | null = null;
  title = "";
  cookie = "";
  readonly visibilityState = "visible";
  readonly hidden = false;
  readonly readyState = "complete";
  // why: React asks whether the document knows the `input` event before it trusts it for text boxes
  oninput: null = null;

  constructor() {
    super(9, "#document", null);
    this.documentElement = this.appendChild(new FakeElement("html", this));
    this.head = this.documentElement.appendChild(new FakeElement("head", this));
    this.body = this.documentElement.appendChild(new FakeElement("body", this));
  }

  createElement(tag: string): FakeElement {
    const name = tag.toLowerCase();
    if (name === "textarea" || name === "input") {
      return new FakeTextControl(name, this);
    }
    if (name === "iframe") {
      return new FakeIFrameElement(name, this);
    }
    if (name === "select") {
      return new FakeSelectElement(name, this);
    }
    if (name === "option") {
      return new FakeOptionElement(name, this);
    }
    return new FakeElement(name, this);
  }

  createElementNS(namespaceURI: string, tag: string): FakeElement {
    return namespaceURI === "http://www.w3.org/1999/xhtml"
      ? this.createElement(tag)
      : new FakeElement(tag, this, namespaceURI);
  }

  createTextNode(text: string): FakeText {
    return new FakeText(String(text), this);
  }

  createComment(text: string): FakeText {
    return new FakeText(String(text), this, true);
  }

  hasFocus(): boolean {
    return true;
  }

  getElementById(id: string): FakeElement | null {
    return this.documentElement.querySelector(`[id="${id}"]`);
  }

  querySelector(selector: string): FakeElement | null {
    return this.querySelectorAll(selector)[0] ?? null;
  }

  querySelectorAll(selector: string): FakeElement[] {
    const found = this.documentElement.querySelectorAll(selector);
    return this.documentElement.matches(selector) ? [this.documentElement, ...found] : found;
  }
}

export class FakeWindow {
  readonly document: FakeDocument;
  readonly navigator = { userAgent: "node-test", platform: "test", language: "en-US", clipboard: undefined };
  readonly location = {
    href: "http://127.0.0.1/",
    origin: "http://127.0.0.1",
    protocol: "http:",
    host: "127.0.0.1",
    hostname: "127.0.0.1",
    port: "",
    pathname: "/",
    search: "",
    hash: "",
    reload() {},
    replace() {},
    assign() {},
  };
  readonly history = { state: null, pushState() {}, replaceState() {}, back() {}, forward() {} };
  readonly localStorage = new FakeStorage();
  readonly sessionStorage = new FakeStorage();
  readonly innerWidth = 1280;
  readonly innerHeight = 800;
  readonly devicePixelRatio = 1;
  readonly HTMLElement = FakeElement;
  readonly Element = FakeElement;
  readonly Node = FakeNode;
  readonly HTMLIFrameElement = FakeIFrameElement;
  readonly HTMLTextAreaElement = FakeTextControl;
  readonly HTMLInputElement = FakeTextControl;
  // why: with these present React takes the same typing and composition path it takes in a current browser
  readonly CompositionEvent = FakeEvent;
  readonly TextEvent = FakeEvent;
  readonly ResizeObserver = FakeObserver;
  readonly IntersectionObserver = FakeObserver;
  readonly MutationObserver = FakeObserver;
  listeners: ListenerEntry[] = [];
  private frames = new Map<number, (ts: number) => void>();
  private nextFrameId = 1;

  constructor() {
    this.document = new FakeDocument();
    this.document.defaultView = this;
  }

  get window(): FakeWindow {
    return this;
  }

  get self(): FakeWindow {
    return this;
  }

  get top(): FakeWindow {
    return this;
  }

  addEventListener = (type: string, fn: Listener, opts?: boolean | { readonly capture?: boolean }): void => {
    addListener(this, type, fn, opts);
  };

  removeEventListener = (type: string, fn: Listener, opts?: boolean | { readonly capture?: boolean }): void => {
    removeListener(this, type, fn, opts);
  };

  dispatchEvent = (ev: FakeEvent): boolean => {
    callListeners(this, ev, "target");
    return true;
  };

  setTimeout = (fn: () => void, ms?: number): unknown => setTimeout(fn, ms);

  clearTimeout = (handle: unknown): void => clearTimeout(handle as ReturnType<typeof setTimeout>);

  setInterval = (fn: () => void, ms?: number): unknown => setInterval(fn, ms);

  clearInterval = (handle: unknown): void => clearInterval(handle as ReturnType<typeof setInterval>);

  requestAnimationFrame = (fn: (ts: number) => void): number => {
    const id = this.nextFrameId;
    this.nextFrameId += 1;
    this.frames.set(id, fn);
    return id;
  };

  cancelAnimationFrame = (id: number): void => {
    this.frames.delete(id);
  };

  /** Runs the callbacks waiting for the next frame; a test calls this where a browser would paint. */
  runFrame(): number {
    const due = Array.from(this.frames.values());
    this.frames.clear();
    for (const fn of due) {
      fn(performance.now());
    }
    return due.length;
  }

  /** Runs frames, one after another, until nobody waits for the next one. */
  runFrames(max = 20): void {
    for (let i = 0; i < max && this.runFrame() > 0; i += 1) {
      // each frame draws one part of the page
    }
  }

  matchMedia = (media: string): Readonly<Record<string, unknown>> => ({
    media,
    matches: false,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
  });

  getComputedStyle = (el: FakeElement): Record<string, unknown> => el.style;

  getSelection = (): null => null;

  scrollTo = (): void => {};

  confirm = (): boolean => true;

  alert = (): void => {};
}

const GLOBAL_NAMES = [
  "window",
  "self",
  "document",
  "navigator",
  "location",
  "history",
  "localStorage",
  "sessionStorage",
  "HTMLElement",
  "Element",
  "Node",
  "HTMLIFrameElement",
  "HTMLTextAreaElement",
  "HTMLInputElement",
  "ResizeObserver",
  "IntersectionObserver",
  "MutationObserver",
  "requestAnimationFrame",
  "cancelAnimationFrame",
  "matchMedia",
  "getComputedStyle",
] as const;

/**
 * Puts a fresh test document in place of the browser globals. Call it before React's DOM code is
 * imported, because that code looks at the document once, as it loads.
 */
export function installFakeDom(): FakeWindow {
  const win = new FakeWindow();
  const source = win as unknown as Record<string, unknown>;
  for (const name of GLOBAL_NAMES) {
    Object.defineProperty(globalThis, name, {
      value: name === "window" || name === "self" ? win : source[name],
      configurable: true,
      writable: true,
    });
  }
  // why: tells React that updates here are driven by a test, so it reports any that escape `act`
  Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
    value: true,
    configurable: true,
    writable: true,
  });
  return win;
}

const nativeValue = Object.getOwnPropertyDescriptor(FakeTextControl.prototype, "value")!;

/**
 * Changes a text box the way a keystroke does: the box's own value changes first, underneath anything
 * a script has put on the element, and then the `input` event says so.
 */
export function userInput(box: FakeTextControl, value: string, inputType: string, data: string | null): void {
  nativeValue.set!.call(box, value);
  box.dispatchEvent(new FakeEvent("input", { inputType, data, cancelable: false }));
}

/** Picks a choice of a drop-down list the way a person does: the list changes first, then `change` says so. */
export function userSelect(list: FakeSelectElement, value: string): void {
  list.value = value;
  list.dispatchEvent(new FakeEvent("change", { cancelable: false }));
}

/** Types `text` one key at a time: key down, the box changes, key up. */
export function typeText(box: FakeTextControl, text: string): void {
  for (const ch of text) {
    const down = new FakeEvent("keydown", { key: ch, isComposing: false });
    box.dispatchEvent(down);
    if (!down.defaultPrevented) {
      userInput(box, `${box.value}${ch}`, "insertText", ch);
    }
    box.dispatchEvent(new FakeEvent("keyup", { key: ch }));
  }
}

/** Presses Backspace `count` times. */
export function pressBackspace(box: FakeTextControl, count: number): void {
  for (let i = 0; i < count; i += 1) {
    const down = new FakeEvent("keydown", { key: "Backspace", isComposing: false });
    box.dispatchEvent(down);
    if (!down.defaultPrevented && box.value.length > 0) {
      userInput(box, box.value.slice(0, -1), "deleteContentBackward", null);
    }
    box.dispatchEvent(new FakeEvent("keyup", { key: "Backspace" }));
  }
}

/**
 * Presses Enter. A browser adds a new line unless a listener cancels the key, so this does the same
 * and returns whether the key was cancelled.
 */
export function pressEnter(
  box: FakeTextControl,
  init: { readonly shiftKey?: boolean; readonly isComposing?: boolean; readonly keyCode?: number } = {},
): boolean {
  const down = new FakeEvent("keydown", {
    key: "Enter",
    shiftKey: init.shiftKey === true,
    isComposing: init.isComposing === true,
    keyCode: init.keyCode ?? 13,
  });
  box.dispatchEvent(down);
  if (!down.defaultPrevented && init.isComposing !== true) {
    userInput(box, `${box.value}\n`, "insertLineBreak", null);
  }
  box.dispatchEvent(new FakeEvent("keyup", { key: "Enter", shiftKey: init.shiftKey === true }));
  return down.defaultPrevented;
}
