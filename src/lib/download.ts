/**
 * 将 Blob 下载交给当前文档后再释放临时 URL，兼容桌面 WebView 的异步下载接收。
 */
export function downloadBlob(blob: Blob, fileName: string, revokeDelayMs = 100): void {
  const objectURL = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = objectURL;
  anchor.download = fileName;
  anchor.style.display = "none";
  document.body.append(anchor);
  try {
    anchor.click();
  } finally {
    anchor.remove();
    window.setTimeout(() => URL.revokeObjectURL(objectURL), revokeDelayMs);
  }
}
