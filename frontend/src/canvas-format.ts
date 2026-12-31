// How a WebGPU canvas's pictures reach the screen in Firefox on Linux. In its
// preferred format (BGRA) the compositor is given the card's own memory, and
// waits in OpenGL for WebGPU's work on it (GL_EXT_semaphore_fd). Where the
// driver has no such thing, it does not wait: pictures show half drawn, torn,
// with blocks of pink (Apple's graphics, before Mesa has it for them). In the
// other format (RGBA), Firefox waits for the picture and copies it, which
// costs 1 to 2 ms of a large one: only where needed, then.

/** The families of cards whose drivers can wait: AMD's, Intel's, NVIDIA's.
 * (WebGPU does not name the card in Firefox; WebGL tells about which it is,
 * "Generic Renderer" for one Firefox does not know.) */
const CAN_WAIT = /Radeon|Intel|GeForce|NVIDIA/;

/** Whether pictures must be copied to the screen, not shared with it. */
export function picturesCopied(): boolean {
  const agent = navigator.userAgent;
  if (!/Firefox\//.test(agent) || !/Linux/.test(agent)) return false;
  try {
    const gl = new OffscreenCanvas(1, 1).getContext("webgl");
    const card = String(gl?.getParameter(gl.RENDERER) ?? "");
    gl?.getExtension("WEBGL_lose_context")?.loseContext();
    return !CAN_WAIT.test(card);
  } catch {
    return true;
  }
}
