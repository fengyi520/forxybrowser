// Cross-store refresh signal. Two stores own the proxy list; importing one
// from the other would close a cycle, so they meet here instead.
type Topic =
  | "proxies"
  | "profiles"
  | "extensions"
  | "accounts"
  | "scripts"
  | "proxy_pool"
  | "mail"
  | "workflows";

const subs: Record<Topic, Set<() => void>> = {
  proxies: new Set(),
  profiles: new Set(),
  extensions: new Set(),
  accounts: new Set(),
  scripts: new Set(),
  proxy_pool: new Set(),
  mail: new Set(),
  workflows: new Set(),
};

export const storeBus = {
  on(topic: Topic, fn: () => void): () => void {
    subs[topic].add(fn);
    return () => subs[topic].delete(fn);
  },
  emit(topic: Topic): void {
    for (const fn of subs[topic]) fn();
  },
};
