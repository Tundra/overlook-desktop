import { useAppStore } from '../../lib/store';

/** macOS overlays the title bar on the webview, so reserve room for the traffic lights. */
export function TitleBar() {
  const os = useAppStore((s) => s.capabilities?.os);
  const height = os && os !== 'macos' ? 'h-3' : 'h-10';

  return <div data-tauri-drag-region className={`${height} shrink-0`} />;
}
