import type { ReactNode } from "react";
import { useLocation } from "react-router-dom";

type RoutePageProps = {
  path: string | string[];
  children: ReactNode;
};

/** 仅渲染当前路由页面，避免所有业务页面同时挂载在同一视图树中。 */
export function RoutePage({ path, children }: RoutePageProps) {
  const location = useLocation();
  return (Array.isArray(path) ? path.includes(location.pathname) : location.pathname === path) ? <>{children}</> : null;
}
