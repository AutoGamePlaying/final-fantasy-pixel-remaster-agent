/** Only the loader-provided React and dsh browser services used by the chapter sidebar. */

interface ReactModule {
  createElement(
    type: unknown,
    props?: Record<string, unknown> | null,
    ...children: unknown[]
  ): unknown;
  useState<T>(initial: T | (() => T)): [T, (value: T | ((previous: T) => T)) => void];
  useEffect(effect: () => (() => void) | undefined, dependencies?: readonly unknown[]): void;
  useRef<T>(initial: T): { current: T };
}

declare const require: (name: "react") => ReactModule;

interface SlotsService {
  inject(name: string, callback: () => void): void;
  register(
    definition: Record<string, unknown>,
    component: (props: { readonly size?: number }) => unknown,
  ): () => void;
}

interface ClientContext {
  effect(callback: () => (() => void) | undefined, label?: string): void;
  slots: SlotsService;
  sidebarRightTabs: {
    register(definition: Record<string, unknown>): () => void;
  };
}

declare const exports: {
  inject: readonly string[];
  apply: (ctx: ClientContext) => void;
};
