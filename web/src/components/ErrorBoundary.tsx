import { Component, type ErrorInfo, type ReactNode } from "react";

interface Props {
  readonly children: ReactNode;
}

interface State {
  readonly failed: boolean;
  readonly message: string;
}

export class ErrorBoundary extends Component<Props, State> {
  constructor(props: Props) {
    super(props);
    this.state = { failed: false, message: "" };
  }

  static getDerivedStateFromError(error: Error): State {
    return { failed: true, message: error.message || "Unexpected console error." };
  }

  override componentDidCatch(_error: Error, _info: ErrorInfo): void {
    return;
  }

  override render(): ReactNode {
    if (this.state.failed) {
      return (
        <main className="login-screen" role="alert">
          <h1>Console View Interrupted</h1>
          <p className="summary-line">{this.state.message}</p>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => this.setState({ failed: false, message: "" })}
          >
            Reload Console View
          </button>
        </main>
      );
    }
    return this.props.children;
  }
}
