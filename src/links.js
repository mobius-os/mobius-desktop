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

module.exports = { navigationTarget, popupTarget, isMobiusAccountPage }
