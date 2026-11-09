// start(url, callbackScheme, ephemeral, nativeWindowHandle | null, done(errorKind | null, callbackUrl | null))
//   errorKind: "cancelled" (closed by the person or by cancel()), "start" (the
//   sheet couldn't open), "failed" (anything else).
// cancel(): closes the sheet that is open, if any.
module.exports = require('./build/Release/mac_web_auth.node')
