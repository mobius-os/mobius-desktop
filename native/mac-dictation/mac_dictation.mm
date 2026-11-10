// Dictation through macOS's own speech recognition (SFSpeechRecognizer) for
// Node/Electron. Chromium's built-in speech recognition only works in Google's
// own Chrome, so the app brings the Mac's: it runs on the device where the Mac
// supports that, and asks for the microphone and speech recognition the way
// any Mac app does. Plain N-API, so the same binary loads in Node and Electron.
//
// One session at a time. Everything below runs on the main queue, except the
// microphone tap, which only reads `feed.request` (an atomic property).

#import <AVFoundation/AVFoundation.h>
#import <Speech/Speech.h>
#include <node_api.h>
#include <string>

@interface MDFeed : NSObject
@property(atomic, strong) SFSpeechAudioBufferRecognitionRequest *request;
@end

@implementation MDFeed
@end

namespace {

// A phrase that fails this soon after it started heard nothing; a few of
// those in a row mean recognition isn't working, so the session ends.
const NSTimeInterval kQuickFailure = 2.0;
const int kQuickFailuresAllowed = 3;
// macOS can start a phrase over after a pause, dropping what it had heard.
// A first word this much later than before marks that restart.
const NSTimeInterval kRestartedPhrase = 1.0;

struct Event {
  std::string kind;
  std::string value;
  bool hasValue;
};

napi_threadsafe_function listener = nullptr;
uint64_t generation = 0;  // bumped by every start and stop; late callbacks compare
uint64_t phrase = 0;      // bumped by every new phrase
AVAudioEngine *engine = nil;
SFSpeechRecognizer *recognizer = nil;
SFSpeechRecognitionTask *task = nil;
MDFeed *feed = nil;
id configurationObserver = nil;
NSString *committed = @"";  // finished phrases
NSString *latest = @"";     // the phrase being recognised
NSTimeInterval latestStart = 0;
NSDate *phraseStartedAt = nil;
int quickFailures = 0;

void StartPhrase(uint64_t mine);

void CallJs(napi_env env, napi_value callback, void *, void *data) {
  Event *event = static_cast<Event *>(data);
  if (env != nullptr && callback != nullptr) {
    napi_value args[2];
    napi_create_string_utf8(env, event->kind.c_str(), event->kind.size(), &args[0]);
    if (event->hasValue) {
      napi_create_string_utf8(env, event->value.c_str(), event->value.size(), &args[1]);
    } else {
      napi_get_null(env, &args[1]);
    }
    napi_value global;
    napi_get_global(env, &global);
    napi_call_function(env, global, callback, 2, args, nullptr);
  }
  delete event;
}

void Emit(const char *kind, NSString *value) {
  if (listener == nullptr) return;
  Event *event = new Event();
  event->kind = kind;
  event->hasValue = value != nil;
  if (value != nil) event->value = value.UTF8String;
  if (napi_call_threadsafe_function(listener, event, napi_tsfn_nonblocking) != napi_ok) delete event;
}

NSString *Join(NSString *before, NSString *after) {
  if (before.length == 0) return after;
  if (after.length == 0) return before;
  return [NSString stringWithFormat:@"%@ %@", before, after];
}

NSString *FirstWord(NSString *text) {
  NSString *trimmed = [text stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
  return [[trimmed componentsSeparatedByCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet]
              .firstObject lowercaseString] ?: @"";
}

/** Did macOS start the phrase over, dropping `latest`? */
bool PhraseRestarted(NSString *text, NSTimeInterval start) {
  if (latest.length == 0) return false;
  if (start > latestStart + kRestartedPhrase) return true;
  return text.length < latest.length / 2 && ![FirstWord(text) isEqualToString:FirstWord(latest)];
}

void TearDown() {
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

void ReleaseListener() {
  if (listener == nullptr) return;
  napi_release_threadsafe_function(listener, napi_tsfn_release);
  listener = nullptr;
}

/** The session ends by itself; `reason` is nil or why. */
void Finish(NSString *reason) {
  Emit("end", reason);
  TearDown();
  ReleaseListener();
}

void OnResult(uint64_t mine, uint64_t mineOfPhrase, NSString *text, NSTimeInterval start, BOOL final, BOOL failed) {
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
    if (++quickFailures >= kQuickFailuresAllowed) return Finish(@"failed");
  }
  StartPhrase(mine);
}

void StartPhrase(uint64_t mine) {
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

void Begin(uint64_t mine) {
  recognizer = [[SFSpeechRecognizer alloc] init];
  if (recognizer == nil || !recognizer.isAvailable) return Finish(@"unavailable");
  engine = [[AVAudioEngine alloc] init];
  AVAudioInputNode *input = engine.inputNode;
  AVAudioFormat *format = [input outputFormatForBus:0];
  if (format.sampleRate <= 0 || format.channelCount == 0) return Finish(@"unavailable");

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
  if (![engine startAndReturnError:&error]) return Finish(@"failed");
  StartPhrase(mine);
}

void AuthorizeMicrophone(uint64_t mine) {
  AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
  if (status == AVAuthorizationStatusAuthorized) return Begin(mine);
  if (status != AVAuthorizationStatusNotDetermined) return Finish(@"blocked");
  [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio
                           completionHandler:^(BOOL granted) {
                             dispatch_async(dispatch_get_main_queue(), ^{
                               if (mine != generation) return;
                               if (granted) Begin(mine);
                               else Finish(@"declined");
                             });
                           }];
}

void Authorize(uint64_t mine) {
  SFSpeechRecognizerAuthorizationStatus status = [SFSpeechRecognizer authorizationStatus];
  if (status == SFSpeechRecognizerAuthorizationStatusAuthorized) return AuthorizeMicrophone(mine);
  if (status != SFSpeechRecognizerAuthorizationStatusNotDetermined) return Finish(@"blocked");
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
bool Described() {
  NSBundle *bundle = NSBundle.mainBundle;
  return [bundle objectForInfoDictionaryKey:@"NSSpeechRecognitionUsageDescription"] != nil &&
         [bundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"] != nil;
}

napi_value Available(napi_env env, napi_callback_info) {
  napi_value result;
  napi_get_boolean(env, Described() && [[SFSpeechRecognizer alloc] init] != nil, &result);
  return result;
}

napi_value Start(napi_env env, napi_callback_info info) {
  size_t argc = 1;
  napi_value argv[1];
  napi_get_cb_info(env, info, &argc, argv, nullptr, nullptr);
  napi_valuetype type = napi_undefined;
  if (argc >= 1) napi_typeof(env, argv[0], &type);
  if (type != napi_function) {
    napi_throw_type_error(env, nullptr, "start(listener)");
    return nullptr;
  }

  TearDown();
  ReleaseListener();

  napi_value name;
  napi_create_string_utf8(env, "mac-dictation", NAPI_AUTO_LENGTH, &name);
  if (napi_create_threadsafe_function(env, argv[0], nullptr, name, 0, 1, nullptr, nullptr, nullptr, CallJs,
                                      &listener) != napi_ok) {
    listener = nullptr;
    napi_throw_error(env, nullptr, "couldn't set up the listener");
    return nullptr;
  }
  // A listening session must not keep the app from quitting.
  napi_unref_threadsafe_function(env, listener);

  if (!Described()) {
    Finish(@"unavailable");
    return nullptr;
  }
  Authorize(generation);
  return nullptr;
}

napi_value Stop(napi_env, napi_callback_info) {
  TearDown();
  ReleaseListener();
  return nullptr;
}

napi_value Init(napi_env env, napi_value exports) {
  napi_property_descriptor properties[] = {
      {"available", nullptr, Available, nullptr, nullptr, nullptr, napi_enumerable, nullptr},
      {"start", nullptr, Start, nullptr, nullptr, nullptr, napi_enumerable, nullptr},
      {"stop", nullptr, Stop, nullptr, nullptr, nullptr, napi_enumerable, nullptr},
  };
  napi_define_properties(env, exports, 3, properties);
  return exports;
}

}  // namespace

NAPI_MODULE(NODE_GYP_MODULE_NAME, Init)
