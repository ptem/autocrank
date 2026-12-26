// Zero-bundler TypeScript contract for Autocrank's first-party vanilla JS globals.
// Loaded by IDEs (or optional `tsc --noEmit --allowJs`) without affecting runtime assets.

interface AutocrankJsonResult<T = Record<string, unknown>> {
  ok: boolean;
  status: number;
  body: (T & { error?: string; ok?: boolean }) | null;
}

interface AutocrankFormResult<T = Record<string, unknown>> {
  ok: boolean;
  status: number;
  data: T | null;
  text: string;
  error: string | null;
  headers: Headers;
}

interface AutocrankLogAppender {
  push(line: string): void;
  flushNow(): void;
  cancel(): void;
}

interface AutocrankJobStreamHandle {
  es: EventSource;
  close(): void;
  appender: AutocrankLogAppender | null;
}

interface AutocrankLruCache<K = string, V = unknown> {
  has(key: K): boolean;
  get(key: K): V | undefined;
  set(key: K, val: V): void;
  delete(key: K): boolean;
  clear(): void;
}

interface AutocrankDomKit {
  esc(s: unknown): string;
  byId(id: string): HTMLElement | null;
  el(
    tag: string,
    attrs?: Record<string, unknown> | null,
    children?: Node | string | number | Array<Node | string | number | false | null | undefined> | null
  ): HTMLElement;
  isTypingInput(el: EventTarget | Element | null): boolean;
  ackVersion(): void;
  substituteArgBullets(tex: string): string;
  copyText(text: string): Promise<void>;
  bindDialog(
    dlg: HTMLDialogElement | null,
    opts?: { onBackdropClose?: (ev: MouseEvent) => void; onClose?: (ev: Event) => void }
  ): void;
  bindDragHandle(
    target: HTMLElement | Document | null,
    opts: {
      selector?: string;
      useWindow?: boolean;
      draggingClass?: string;
      canStart?: (ev: PointerEvent, handle: HTMLElement) => boolean;
      onStart?: (ev: PointerEvent, handle: HTMLElement) => void;
      onMove?: (ev: PointerEvent, handle: HTMLElement) => void;
      onEnd?: (ev: PointerEvent, handle: HTMLElement) => void;
      canReset?: (ev: MouseEvent, handle: HTMLElement) => boolean;
      onReset?: (ev: MouseEvent, handle: HTMLElement) => void;
    }
  ): void;
  bindPanZoom(opts: {
    vp: HTMLElement;
    stage: HTMLElement;
    minScale?: number;
    maxScale?: number;
    panClass?: string;
    zoomPctEl?: HTMLElement | null;
    getZoomPctEl?: () => HTMLElement | null;
    getState: () => { tx: number; ty: number; scale: number };
    setState: (st: { tx: number; ty: number; scale: number }) => void;
    isPanIgnored?: (ev: MouseEvent) => boolean;
    isWheelIgnored?: (ev: WheelEvent) => boolean;
    isWheelScrollBox?: (ev: WheelEvent) => boolean;
  }): {
    apply(): void;
    zoomAt(factor: number, cx: number, cy: number): void;
    wasDragged(): boolean;
  };
  createLruCache<K = string, V = unknown>(maxEntries?: number): AutocrankLruCache<K, V>;
  diffLines(oldText: unknown, newText: unknown): Array<{ kind: "eq" | "add" | "del"; text: string }>;
  csrf(): string;
  csrfHeaders(token?: string | null, extra?: Record<string, string>): Record<string, string>;
  extractHttpError(status: number, parsed: unknown, rawText: string): string;
  parseJsonResponse<T = Record<string, unknown>>(r: Response): Promise<AutocrankJsonResult<T>>;
  getJson<T = Record<string, unknown>>(url: string, opts?: RequestInit): Promise<AutocrankJsonResult<T>>;
  postJson<T = Record<string, unknown>>(
    url: string,
    payload?: unknown,
    opts?: { csrf?: string; headers?: Record<string, string>; signal?: AbortSignal }
  ): Promise<AutocrankJsonResult<T>>;
  postForm<T = Record<string, unknown>>(
    url: string,
    params?: Record<string, unknown> | URLSearchParams | FormData,
    opts?: { csrf?: string; headers?: Record<string, string>; signal?: AbortSignal }
  ): Promise<AutocrankFormResult<T>>;
  createLogAppender(
    preEl: HTMLElement | null,
    opts?: { stickToBottom?: boolean; clearOnFirst?: boolean }
  ): AutocrankLogAppender;
  streamJob(
    preEl: HTMLElement | null,
    opts?: {
      streamUrl?: string;
      clearOnFirst?: boolean;
      stickToBottom?: boolean;
      localOnly?: boolean;
      onLine?: (line: string) => void;
      onDone?: (line: string, wasCancelled: boolean) => void;
      onError?: (line: string, hadNoMsg: boolean) => void;
    }
  ): AutocrankJobStreamHandle | null;
}

interface AutocrankGlobal {
  shellConfig?: {
    macros: Record<string, string>;
    symbolOrigins?: Record<string, string>;
    acConventions?: Array<Record<string, unknown>>;
    activeThread?: string;
    csrf: string;
    liveSync: boolean;
    swarmPoll: boolean;
    settingsJsUrl: string;
  };
  macros?: Record<string, string>;
  csrf?: string;
  dirty?: boolean;
  dirtyScope?: (key: string, isDirty: boolean) => void;
  clearAllDirtyScopes?: () => void;
  pendingReload?: boolean;
  jobES?: EventSource | null;
  jobRedirectTimer?: number | null;
  dom: AutocrankDomKit;
  renderMath(root?: Element | null, extraMacros?: Record<string, string>): void;
  renderMathLazy(
    scroller: Element | null,
    blocks: NodeListOf<Element> | Element[] | null,
    opts?: { atTop?: boolean; eagerCount?: number; eagerMargin?: number; rootMargin?: string; onTypeset?: (el: Element) => void }
  ): void;
  copyText(btn: HTMLElement | null, text: string, copiedLabel?: string, ms?: number): Promise<void>;
  fmtElapsed?: (ms: number) => string;
  ensureLiveChip?: (sw: Element | null, stageCode?: string) => void;
  toast?: (msg: string, isError?: boolean) => void;
  reloadPreservingScroll?: () => void;
  switchThread?: (sel: HTMLSelectElement) => void;
  syncLibraryThread?: () => void;
  busyStart?: () => void;
  busyEnd?: () => void;
  busyNav?: () => void;
  openCardModal?: (cardRef: string, opts?: Record<string, unknown>) => void;
  openRefereeReportModal?: (dlg: HTMLDialogElement | null, data: Record<string, unknown>, initialTarget?: string) => void;
  openSettingsOverlay?: (opts?: Record<string, unknown>) => void;
  boardSaveRestore?: () => void;
  softRefreshLab?: () => boolean;
  attachMdHighlight?: (el: HTMLTextAreaElement, opts?: Record<string, unknown>) => { destroy(): void; sync(): void; setMode(m: string): void; syncMetrics(): void } | null;
  initJobLiveStream?: (
    preEl?: HTMLElement | null,
    opts?: Record<string, unknown>
  ) => EventSource | null;
  mdEditor?: {
    mount(el: HTMLTextAreaElement, opts?: Record<string, unknown>): { destroy(): void; sync(): void };
    mountAll(root?: Element | Document | null): Array<{ destroy(): void; sync(): void }>;
  };
  mdHighlight?: {
    attach(el: HTMLTextAreaElement, opts?: Record<string, unknown>): { destroy(): void; sync(): void };
  };
  board?: Record<string, unknown>;
  lib?: Record<string, unknown>;
  _cm?: Record<string, unknown>;
  [key: string]: unknown;
}

interface Window {
  Autocrank: AutocrankGlobal;
  renderMathInElement?: (el: Element, opts?: Record<string, unknown>) => void;
  reloadPreservingScroll?: () => void;
}
