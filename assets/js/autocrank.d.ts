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

interface AutocrankDomKit {
  esc(s: unknown): string;
  byId(id: string): HTMLElement | null;
  el(
    tag: string,
    attrs?: Record<string, unknown> | null,
    children?: Node | string | number | Array<Node | string | number | false | null | undefined> | null
  ): HTMLElement;
  isTypingInput(el: Element | null): boolean;
  copyText(text: string): Promise<void>;
  bindDialog(
    dlg: HTMLDialogElement | null,
    opts?: { onBackdropClose?: (ev: MouseEvent) => void; onClose?: (ev: Event) => void }
  ): void;
  bindDragHandle(
    handle: HTMLElement | null,
    opts: {
      draggingClass?: string;
      canStart?: (ev: PointerEvent) => boolean;
      onStart?: (ev: PointerEvent) => void;
      onMove?: (ev: PointerEvent) => void;
      onEnd?: (ev: PointerEvent) => void;
      onReset?: (ev: MouseEvent) => void;
    }
  ): void;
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
    params?: Record<string, unknown>,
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
    csrf: string;
    liveSync: boolean;
    swarmPoll: boolean;
    settingsJsUrl: string;
  };
  macros?: Record<string, string>;
  csrf?: string;
  dirty?: boolean;
  dirtyScope?: {
    set(key: string, isDirty: boolean): void;
    clear(key: string): void;
  };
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
  toast?: (msg: string, isError?: boolean) => void;
  reloadPreservingScroll?: () => void;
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
  [key: string]: unknown;
}

interface Window {
  Autocrank: AutocrankGlobal;
  renderMathInElement?: (el: Element, opts?: Record<string, unknown>) => void;
  reloadPreservingScroll?: () => void;
}
