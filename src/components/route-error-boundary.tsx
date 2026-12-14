import { Component, type ReactNode } from "react";
import { Button } from "./ui/button";
import { Alert, AlertDescription, AlertTitle } from "./ui/alert";

type RouteErrorBoundaryProps = {
  routeKey: string;
  children: ReactNode;
};

type RouteErrorBoundaryState = {
  hasError: boolean;
};

/** 捕获路由懒加载或页面渲染错误，避免桌面窗口变成空白页。 */
export class RouteErrorBoundary extends Component<RouteErrorBoundaryProps, RouteErrorBoundaryState> {
  state: RouteErrorBoundaryState = { hasError: false };

  static getDerivedStateFromError(): RouteErrorBoundaryState {
    return { hasError: true };
  }

  componentDidUpdate(previousProps: RouteErrorBoundaryProps) {
    if (previousProps.routeKey !== this.props.routeKey && this.state.hasError) {
      this.setState({ hasError: false });
    }
  }

  render() {
    if (this.state.hasError) {
      return <Alert variant="destructive" role="alert" className="mx-auto max-w-xl"><AlertTitle>页面加载失败</AlertTitle><AlertDescription>当前页面模块无法加载。重新加载后会再次读取本地数据库状态，未提交的页面草稿不会自动发布。</AlertDescription><Button className="mt-4" variant="outline" onClick={() => window.location.reload()}>重新加载页面</Button></Alert>;
    }
    return this.props.children;
  }
}
