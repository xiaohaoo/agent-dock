import { createHashRouter, type RouteObject } from "react-router-dom";

let disposeActiveRouter: (() => void) | undefined;

/** 为地址栏直接修改 hash 产生的记录补齐索引，使 POP 草稿阻断也能恢复原位置。 */
export function createWorkspaceHashRouter(routeList: RouteObject[]) {
  disposeActiveRouter?.();
  let lastIndex = 0;
  const readIndex = () => {
    const state: unknown = window.history.state;
    return typeof state === "object" && state !== null && "idx" in state && typeof state.idx === "number" && Number.isSafeInteger(state.idx) ? state.idx : undefined;
  };
  const trackHashNavigation = () => {
    const index = readIndex();
    if (index !== undefined) { lastIndex = index; return; }
    const state: unknown = window.history.state;
    lastIndex += 1;
    // React Router 7 的 hash history 通过 idx 计算回退距离；浏览器原生 hash 记录不带该字段。
    window.history.replaceState({ ...(typeof state === "object" && state !== null ? state : {}), idx: lastIndex, key: crypto.randomUUID() }, "");
  };
  window.addEventListener("popstate", trackHashNavigation, true);
  const router = createHashRouter(routeList);
  lastIndex = readIndex() ?? 0;
  const unsubscribe = router.subscribe(() => { lastIndex = readIndex() ?? lastIndex; });
  disposeActiveRouter = () => {
    window.removeEventListener("popstate", trackHashNavigation, true);
    unsubscribe();
    router.dispose();
  };
  return router;
}

if (import.meta.hot) import.meta.hot.dispose(() => { disposeActiveRouter?.(); disposeActiveRouter = undefined; });
