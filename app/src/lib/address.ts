/**
 * Whether an address is plainly one of this computer or the local network. For hints only: what may be sent there is
 * decided in the app (private_model.rs).
 */
export function onThisNetwork(url: string): boolean {
  try {
    const host = new URL(url.trim()).hostname
    return !/[.:]/.test(host) || /\.local$|^\[::1\]$|^(127|10|192\.168|169\.254|172\.(1[6-9]|2\d|3[01]))\.[\d.]+$/.test(host)
  } catch {
    return false
  }
}

/** The host and port of an endpoint address, or the text itself when it is not an address. */
export function hostOf(url: string): string {
  try {
    return new URL(url).host
  } catch {
    return url
  }
}
