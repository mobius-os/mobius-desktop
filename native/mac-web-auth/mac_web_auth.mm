// macOS's system sign-in sheet (ASWebAuthenticationSession) for Node/Electron.
// The sheet runs Safari's engine outside the app, so providers that refuse
// embedded browsers (Google) accept it, and it hands the app's callback URL
// straight back. Plain N-API, so the same binary loads in Node and Electron.

#import <AppKit/AppKit.h>
#import <AuthenticationServices/AuthenticationServices.h>
#include <node_api.h>
#include <string>

@interface MWAPresenter : NSObject <ASWebAuthenticationPresentationContextProviding>
@property(nonatomic, weak) NSWindow *window;
@end

@implementation MWAPresenter
- (ASPresentationAnchor)presentationAnchorForWebAuthenticationSession:(ASWebAuthenticationSession *)session {
  return self.window ?: NSApp.keyWindow ?: NSApp.mainWindow ?: NSApp.windows.firstObject;
}
@end

namespace {

ASWebAuthenticationSession *current = nil;
MWAPresenter *presenter = nil;  // the session keeps only a weak reference

struct Result {
  std::string error;  // empty on success
  std::string url;
};

void CallJs(napi_env env, napi_value callback, void *, void *data) {
  Result *result = static_cast<Result *>(data);
  if (env != nullptr && callback != nullptr) {
    napi_value args[2];
    if (result->error.empty()) {
      napi_get_null(env, &args[0]);
      napi_create_string_utf8(env, result->url.c_str(), result->url.size(), &args[1]);
    } else {
      napi_create_string_utf8(env, result->error.c_str(), result->error.size(), &args[0]);
      napi_get_null(env, &args[1]);
    }
    napi_value global;
    napi_get_global(env, &global);
    napi_call_function(env, global, callback, 2, args, nullptr);
  }
  delete result;
}

std::string StringArg(napi_env env, napi_value value) {
  size_t length = 0;
  if (napi_get_value_string_utf8(env, value, nullptr, 0, &length) != napi_ok) return "";
  std::string text(length, '\0');
  napi_get_value_string_utf8(env, value, &text[0], length + 1, &length);
  return text;
}

NSWindow *WindowFromHandle(napi_env env, napi_value value) {
  bool isBuffer = false;
  if (napi_is_buffer(env, value, &isBuffer) != napi_ok || !isBuffer) return nil;
  void *data = nullptr;
  size_t length = 0;
  napi_get_buffer_info(env, value, &data, &length);
  if (length < sizeof(void *)) return nil;
  // Electron's getNativeWindowHandle() on macOS: an NSView pointer.
  NSView *view = (__bridge NSView *)(*static_cast<void **>(data));
  return view.window;
}

napi_value Throw(napi_env env, const char *message) {
  napi_throw_type_error(env, nullptr, message);
  return nullptr;
}

napi_value Start(napi_env env, napi_callback_info info) {
  size_t argc = 5;
  napi_value argv[5];
  napi_get_cb_info(env, info, &argc, argv, nullptr, nullptr);
  if (argc < 5) return Throw(env, "start(url, scheme, ephemeral, windowHandle, done)");
  napi_valuetype type;
  napi_typeof(env, argv[4], &type);
  if (type != napi_function) return Throw(env, "done must be a function");

  NSURL *url = [NSURL URLWithString:[NSString stringWithUTF8String:StringArg(env, argv[0]).c_str()]];
  NSString *scheme = [NSString stringWithUTF8String:StringArg(env, argv[1]).c_str()];
  bool ephemeral = false;
  napi_get_value_bool(env, argv[2], &ephemeral);
  if (url == nil || scheme.length == 0) return Throw(env, "a valid url and scheme are needed");

  napi_value name;
  napi_create_string_utf8(env, "mac-web-auth", NAPI_AUTO_LENGTH, &name);
  napi_threadsafe_function done;
  if (napi_create_threadsafe_function(env, argv[4], nullptr, name, 0, 1, nullptr, nullptr, nullptr, CallJs, &done) != napi_ok) {
    return Throw(env, "couldn't set up the callback");
  }

  // One sheet at a time: a new sign-in replaces the old one (which reports "cancelled").
  [current cancel];

  ASWebAuthenticationSession *session = [[ASWebAuthenticationSession alloc]
            initWithURL:url
      callbackURLScheme:scheme
      completionHandler:^(NSURL *callbackURL, NSError *error) {
        Result *result = new Result();
        if (callbackURL != nil) {
          result->url = callbackURL.absoluteString.UTF8String;
        } else if ([error.domain isEqualToString:ASWebAuthenticationSessionErrorDomain] &&
                   error.code == ASWebAuthenticationSessionErrorCodeCanceledLogin) {
          result->error = "cancelled";
        } else {
          result->error = "failed";
        }
        napi_call_threadsafe_function(done, result, napi_tsfn_blocking);
        napi_release_threadsafe_function(done, napi_tsfn_release);
      }];

  if (presenter == nil) presenter = [[MWAPresenter alloc] init];
  presenter.window = WindowFromHandle(env, argv[3]);
  session.presentationContextProvider = presenter;
  session.prefersEphemeralWebBrowserSession = ephemeral;
  current = session;

  if (![session start]) {
    // The completion handler won't run; report it here instead.
    current = nil;
    napi_release_threadsafe_function(done, napi_tsfn_abort);
    napi_value args[2];
    napi_create_string_utf8(env, "start", NAPI_AUTO_LENGTH, &args[0]);
    napi_get_null(env, &args[1]);
    napi_value global;
    napi_get_global(env, &global);
    napi_call_function(env, global, argv[4], 2, args, nullptr);
  }
  return nullptr;
}

napi_value Cancel(napi_env env, napi_callback_info) {
  [current cancel];
  current = nil;
  return nullptr;
}

napi_value Init(napi_env env, napi_value exports) {
  napi_property_descriptor properties[] = {
      {"start", nullptr, Start, nullptr, nullptr, nullptr, napi_enumerable, nullptr},
      {"cancel", nullptr, Cancel, nullptr, nullptr, nullptr, napi_enumerable, nullptr},
  };
  napi_define_properties(env, exports, 2, properties);
  return exports;
}

}  // namespace

NAPI_MODULE(NODE_GYP_MODULE_NAME, Init)
