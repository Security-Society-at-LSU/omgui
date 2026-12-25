export async function drawPicture(canvas: HTMLCanvasElement, bytes: Uint8Array, mime: string,
  options?: {signal?: AbortSignal; clear?: boolean}) {
  const data = new Uint8Array(bytes.buffer as ArrayBuffer, bytes.byteOffset, bytes.byteLength);
  const bitmap = await createImageBitmap(new Blob([data], {type: mime}));
  try {
    if (options?.signal?.aborted) return false;
    if (canvas.width !== bitmap.width) canvas.width = bitmap.width;
    if (canvas.height !== bitmap.height) canvas.height = bitmap.height;
    const context = canvas.getContext('2d');
    if (!context) return false;
    if (options?.clear) context.clearRect(0, 0, bitmap.width, bitmap.height);
    context.drawImage(bitmap, 0, 0);
    return true;
  } finally {
    bitmap.close();
  }
}
