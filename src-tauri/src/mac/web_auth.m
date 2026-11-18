// macOS's system sign-in sheet (ASWebAuthenticationSession). The sheet runs
// Safari's engine outside the app, so providers that refuse embedded browsers
// (Google) accept it, it fills in saved passwords and passkeys, and it hands
// the app's return link straight back. A plain C interface for the Rust side
// (web_auth.rs); every call is made on the main thread.

#import <AppKit/AppKit.h>
#import <AuthenticationServices/AuthenticationServices.h>
#include <stdbool.h>

typedef void (*mwa_done)(void *context, const char *error, const char *url);

@interface MWAPresenter : NSObject <ASWebAuthenticationPresentationContextProviding>
@property(nonatomic, weak) NSWindow *window;
@end

@implementation MWAPresenter
- (ASPresentationAnchor)presentationAnchorForWebAuthenticationSession:(ASWebAuthenticationSession *)session {
  return self.window ?: NSApp.keyWindow ?: NSApp.mainWindow ?: NSApp.windows.firstObject;
}
@end

static ASWebAuthenticationSession *current = nil;
static MWAPresenter *presenter = nil;  // the session keeps only a weak reference

// Opens the sheet on `window` (an NSWindow, or NULL). `done` runs exactly once
// with error NULL and the return link, or with "cancelled" (closed by the
// person or by mwa_cancel) or "failed". Returns false, without calling `done`,
// when the sheet couldn't open at all.
bool mwa_start(const char *url_text, const char *scheme_text, bool ephemeral, void *window,
               mwa_done done, void *context) {
  NSURL *url = [NSURL URLWithString:[NSString stringWithUTF8String:url_text]];
  NSString *scheme = [NSString stringWithUTF8String:scheme_text];
  if (url == nil || scheme.length == 0) return false;

  // One sheet at a time: a new sign-in replaces the old one (which reports "cancelled").
  [current cancel];

  ASWebAuthenticationSession *session = [[ASWebAuthenticationSession alloc]
            initWithURL:url
      callbackURLScheme:scheme
      completionHandler:^(NSURL *callbackURL, NSError *error) {
        if (callbackURL != nil) {
          done(context, NULL, callbackURL.absoluteString.UTF8String);
        } else if ([error.domain isEqualToString:ASWebAuthenticationSessionErrorDomain] &&
                   error.code == ASWebAuthenticationSessionErrorCodeCanceledLogin) {
          done(context, "cancelled", NULL);
        } else {
          done(context, "failed", NULL);
        }
      }];

  if (presenter == nil) presenter = [[MWAPresenter alloc] init];
  presenter.window = (__bridge NSWindow *)window;
  session.presentationContextProvider = presenter;
  session.prefersEphemeralWebBrowserSession = ephemeral;
  current = session;

  if (![session start]) {
    // The completion handler won't run.
    current = nil;
    return false;
  }
  return true;
}

// Closes the sheet that is open, if any.
void mwa_cancel(void) {
  [current cancel];
  current = nil;
}
