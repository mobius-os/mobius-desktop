// Dictation through macOS's own speech recognition (SFSpeechRecognizer).
// WebKit has no speech recognition the shell can use, so the app brings the
// Mac's: it runs on the device where the Mac supports that, and asks for the
// microphone and speech recognition the way any Mac app does. A plain C
// interface for the Rust side (dictation.rs).
//
// One session at a time. Everything below runs on the main queue, except the
// microphone tap, which only reads `feed.request` (an atomic property).

#import <AVFoundation/AVFoundation.h>
#import <Speech/Speech.h>
#include <stdbool.h>

// kind "text" (value: everything heard so far) or "end" (value: NULL or why).
typedef void (*md_listener)(const char *kind, const char *value);

@interface MDFeed : NSObject
@property(atomic, strong) SFSpeechAudioBufferRecognitionRequest *request;
@end

@implementation MDFeed
@end

// A phrase that fails this soon after it started heard nothing; a few of
// those in a row mean recognition isn't working, so the session ends.
static const NSTimeInterval kQuickFailure = 2.0;
static const int kQuickFailuresAllowed = 3;
// macOS can start a phrase over after a pause, dropping what it had heard.
// A first word this much later than before marks that restart.
static const NSTimeInterval kRestartedPhrase = 1.0;

static md_listener listener = NULL;
static uint64_t generation = 0;  // bumped by every start and stop; late callbacks compare
static uint64_t phrase = 0;      // bumped by every new phrase
static AVAudioEngine *engine = nil;
static SFSpeechRecognizer *recognizer = nil;
static SFSpeechRecognitionTask *task = nil;
static MDFeed *feed = nil;
static id configurationObserver = nil;
static NSString *committed = @"";  // finished phrases
static NSString *latest = @"";     // the phrase being recognised
static NSTimeInterval latestStart = 0;
static NSDate *phraseStartedAt = nil;
static int quickFailures = 0;

static void StartPhrase(uint64_t mine);

static void Emit(const char *kind, NSString *value) {
  if (listener == NULL) return;
  listener(kind, value != nil ? value.UTF8String : NULL);
}

static NSString *Join(NSString *before, NSString *after) {
  if (before.length == 0) return after;
  if (after.length == 0) return before;
  return [NSString stringWithFormat:@"%@ %@", before, after];
}

static NSString *FirstWord(NSString *text) {
  NSString *trimmed = [text stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
  return [[trimmed componentsSeparatedByCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet]
              .firstObject lowercaseString] ?: @"";
}

/** Did macOS start the phrase over, dropping `latest`? */
static bool PhraseRestarted(NSString *text, NSTimeInterval start) {
  if (latest.length == 0) return false;
  if (start > latestStart + kRestartedPhrase) return true;
  return text.length < latest.length / 2 && ![FirstWord(text) isEqualToString:FirstWord(latest)];
}

static void TearDown() {
  generation += 1;
  feed.request = nil;
  if (configurationObserver != nil) {
    [NSNotificationCenter.defaultCenter removeObserver:configurationObserver];
    configurationObserver = nil;
  }
  if (engine != nil) {
    [engine.inputNode removeTapOnBus:0];
    [engine stop];
  }
  [task cancel];
  engine = nil;
  task = nil;
  recognizer = nil;
  feed = nil;
  committed = @"";
  latest = @"";
  latestStart = 0;
  quickFailures = 0;
}

static void ReleaseListener() { listener = NULL; }

/** The session ends by itself; `reason` is nil or why. */
static void Finish(NSString *reason) {
  Emit("end", reason);
  TearDown();
  ReleaseListener();
}

static void OnResult(uint64_t mine, uint64_t mineOfPhrase, NSString *text, NSTimeInterval start, BOOL final, BOOL failed) {
  if (mine != generation || mineOfPhrase != phrase) return;
  if (text.length > 0) {
    if (PhraseRestarted(text, start)) committed = Join(committed, latest);
    latest = text;
    latestStart = start;
    quickFailures = 0;
    Emit("text", Join(committed, latest));
  }
  if (!final && !failed) return;
  // The phrase is over: after a pause, at the server's one-minute limit, or
  // with an error. Keep what it heard and listen on with a new phrase.
  committed = Join(committed, latest);
  latest = @"";
  latestStart = 0;
  if (failed && -phraseStartedAt.timeIntervalSinceNow < kQuickFailure) {
    if (++quickFailures >= kQuickFailuresAllowed) { Finish(@"failed"); return; }
  }
  StartPhrase(mine);
}

static void StartPhrase(uint64_t mine) {
  [feed.request endAudio];
  SFSpeechAudioBufferRecognitionRequest *request = [[SFSpeechAudioBufferRecognitionRequest alloc] init];
  request.shouldReportPartialResults = YES;
  if (recognizer.supportsOnDeviceRecognition) request.requiresOnDeviceRecognition = YES;
  if (@available(macOS 13.0, *)) request.addsPunctuation = YES;
  uint64_t mineOfPhrase = ++phrase;
  phraseStartedAt = [NSDate date];
  feed.request = request;
  task = [recognizer recognitionTaskWithRequest:request
                                  resultHandler:^(SFSpeechRecognitionResult *result, NSError *error) {
                                    NSString *text = result.bestTranscription.formattedString;
                                    NSTimeInterval start = result.bestTranscription.segments.firstObject.timestamp;
                                    BOOL final = result.isFinal;
                                    BOOL failed = error != nil;
                                    dispatch_async(dispatch_get_main_queue(), ^{
                                      OnResult(mine, mineOfPhrase, text, start, final, failed);
                                    });
                                  }];
}

static void Begin(uint64_t mine) {
  recognizer = [[SFSpeechRecognizer alloc] init];
  if (recognizer == nil || !recognizer.isAvailable) { Finish(@"unavailable"); return; }
  engine = [[AVAudioEngine alloc] init];
  AVAudioInputNode *input = engine.inputNode;
  AVAudioFormat *format = [input outputFormatForBus:0];
  if (format.sampleRate <= 0 || format.channelCount == 0) { Finish(@"unavailable"); return; }

  feed = [[MDFeed alloc] init];
  MDFeed *tapFeed = feed;
  [input installTapOnBus:0
              bufferSize:1024
                  format:format
                   block:^(AVAudioPCMBuffer *buffer, AVAudioTime *when) {
                     [tapFeed.request appendAudioPCMBuffer:buffer];
                   }];
  // A microphone plugged in or out stops the engine; end rather than hang.
  configurationObserver = [NSNotificationCenter.defaultCenter
      addObserverForName:AVAudioEngineConfigurationChangeNotification
                  object:engine
                   queue:NSOperationQueue.mainQueue
              usingBlock:^(NSNotification *note) {
                if (mine == generation) Finish(nil);
              }];
  [engine prepare];
  NSError *error = nil;
  if (![engine startAndReturnError:&error]) { Finish(@"failed"); return; }
  StartPhrase(mine);
}

static void AuthorizeMicrophone(uint64_t mine) {
  AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
  if (status == AVAuthorizationStatusAuthorized) { Begin(mine); return; }
  if (status != AVAuthorizationStatusNotDetermined) { Finish(@"blocked"); return; }
  [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio
                           completionHandler:^(BOOL granted) {
                             dispatch_async(dispatch_get_main_queue(), ^{
                               if (mine != generation) return;
                               if (granted) Begin(mine);
                               else Finish(@"declined");
                             });
                           }];
}

static void Authorize(uint64_t mine) {
  SFSpeechRecognizerAuthorizationStatus status = [SFSpeechRecognizer authorizationStatus];
  if (status == SFSpeechRecognizerAuthorizationStatusAuthorized) { AuthorizeMicrophone(mine); return; }
  if (status != SFSpeechRecognizerAuthorizationStatusNotDetermined) { Finish(@"blocked"); return; }
  [SFSpeechRecognizer requestAuthorization:^(SFSpeechRecognizerAuthorizationStatus answer) {
    dispatch_async(dispatch_get_main_queue(), ^{
      if (mine != generation) return;
      if (answer == SFSpeechRecognizerAuthorizationStatusAuthorized) AuthorizeMicrophone(mine);
      else Finish(@"declined");
    });
  }];
}

// macOS ends the process if an app asks for these without saying why in its
// Info.plist (as when running from source inside Electron's own bundle).
static bool Described() {
  NSBundle *bundle = NSBundle.mainBundle;
  return [bundle objectForInfoDictionaryKey:@"NSSpeechRecognitionUsageDescription"] != nil &&
         [bundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"] != nil;
}

// Whether this Mac (and this build of the app) can dictate.
bool md_available(void) {
  return Described() && [[SFSpeechRecognizer alloc] init] != nil;
}

// Listens to the microphone and transcribes; a new start ends the previous
// session silently. `on_update` gets "text" with everything heard since the
// start, as it currently reads, and "end" when the session is over by itself:
// value NULL, "declined" (the person just said no to the macOS prompt),
// "blocked" (microphone or speech recognition is off for the app in System
// Settings), "unavailable" (no microphone or recogniser) or "failed".
void md_start(md_listener on_update) {
  TearDown();
  ReleaseListener();
  listener = on_update;
  if (!Described()) {
    Finish(@"unavailable");
    return;
  }
  Authorize(generation);
}

// Ends the session, without an "end" update.
void md_stop(void) {
  TearDown();
  ReleaseListener();
}
