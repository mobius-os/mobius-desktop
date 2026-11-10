// available(): whether this Mac (and this build of the app) can dictate.
// start(listener(kind, value)): listens to the microphone and transcribes.
//   kind "text": value is everything heard since start, as it currently reads
//     (earlier words can still change while a phrase is being recognised).
//   kind "end": the session is over by itself; value is null or why:
//     "declined" (the person just said no to the macOS prompt),
//     "blocked" (microphone or speech recognition is off for the app in
//     System Settings), "unavailable" (no microphone or recogniser), "failed".
//   A new start() ends the previous session silently.
// stop(): ends the session, without an "end" event.
module.exports = require('./build/Release/mac_dictation.node')
