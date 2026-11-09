// Where a link from a workspace page goes. The workspace and mobius.you (its
// sign-in) stay in the app; other web pages and app links (mailto:, …) open
// in the computer's own browser or app; anything else is refused.

const MOBIUS_HOSTS = new Set(['mobius.you', 'www.mobius.you'])
const EXTERNAL_SCHEMES = new Set(['http:', 'https:', 'mailto:', 'tel:', 'sms:'])

function parse(url) {
  try {
    return new URL(url)
  } catch {
    return null
  }
}

function isMobiusAccountPage(url) {
  const parsed = parse(url)
  return !!parsed && parsed.protocol === 'https:' && MOBIUS_HOSTS.has(parsed.hostname)
}

/** "stay" | "external" | "block" for a top-level navigation of a workspace window. */
function navigationTarget(url, workspaceOrigin) {
  const parsed = parse(url)
  if (!parsed) return 'block'
  if (parsed.origin === workspaceOrigin) return 'stay'
  if (isMobiusAccountPage(url)) return 'stay'
  return EXTERNAL_SCHEMES.has(parsed.protocol) ? 'external' : 'block'
}

/**
 * "child" | "external" | "block" for a page the workspace opens in a new
 * window. A blank window stays in the app: integrations open one first and
 * then send it to a provider's sign-in, which must come back to the page that
 * opened it. So does a page of the workspace itself.
 */
function popupTarget(url, workspaceOrigin) {
  if (url === '' || url === 'about:blank') return 'child'
  const parsed = parse(url)
  if (!parsed) return 'block'
  if (parsed.origin === workspaceOrigin) return 'child'
  return EXTERNAL_SCHEMES.has(parsed.protocol) ? 'external' : 'block'
}

/**
 * Where a navigation of the in-app sign-in window goes:
 * - "callback": the sign-in's answer (the app's own return link), caught by the app;
 * - "browser":  Google's sign-in, which refuses to run inside apps, so the
 *               sign-in continues in the computer's browser;
 * - "stay":     mobius.you itself and Apple's sign-in pages;
 * - "external": any other web page (privacy policy links, GitHub, …);
 * - "block":    anything else.
 * accountOrigin is mobius.you, or a stand-in during development.
 */
function signInTarget(url, accountOrigin, callbackScheme) {
  const parsed = parse(url)
  if (!parsed) return 'block'
  if (parsed.protocol === `${callbackScheme}:`) return 'callback'
  if (parsed.protocol !== 'https:' && parsed.origin !== accountOrigin) {
    return parsed.protocol === 'http:' ? 'external' : 'block'
  }
  if (parsed.origin === accountOrigin || isMobiusAccountPage(url)) return 'stay'
  const host = parsed.hostname
  if (host === 'accounts.google.com') return 'browser'
  if (host === 'apple.com' || host.endsWith('.apple.com')) return 'stay'
  return 'external'
}

module.exports = { navigationTarget, popupTarget, isMobiusAccountPage, signInTarget }
