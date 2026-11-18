// Decides where the page itself (never a frame) may go, when its response
// arrives. WKWebView asks the app about every navigation, frames included,
// and Tauri's check only sees the address; the response says whether it is
// the page's own. So this sits in front of Tauri's navigation delegate:
// it answers that one question and hands everything else on unchanged.
// A plain C interface for the Rust side (platform.rs); main thread only.

#import <WebKit/WebKit.h>
#import <objc/runtime.h>
#include <stdbool.h>

// Returns whether the page may show `url`; when not, the app deals with it
// (opens it in the browser, …) and the navigation is cancelled.
typedef bool (*mng_decide)(void *context, const char *url);
typedef void (*mng_release)(void *context);

@interface MNGGuard : NSObject <WKNavigationDelegate>
@property(nonatomic, strong) id<WKNavigationDelegate> inner;
@property(nonatomic) mng_decide decide;
@property(nonatomic) mng_release releaseContext;
@property(nonatomic) void *context;
@end

@implementation MNGGuard

- (BOOL)respondsToSelector:(SEL)selector {
  return [super respondsToSelector:selector] || [self.inner respondsToSelector:selector];
}

- (id)forwardingTargetForSelector:(SEL)selector {
  return [self.inner respondsToSelector:selector] ? self.inner : nil;
}

- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationResponse:(WKNavigationResponse *)response
                      decisionHandler:(void (^)(WKNavigationResponsePolicy))decisionHandler {
  NSURL *url = response.response.URL;
  if (response.isForMainFrame && url != nil && !self.decide(self.context, url.absoluteString.UTF8String)) {
    decisionHandler(WKNavigationResponsePolicyCancel);
    return;
  }
  if ([self.inner respondsToSelector:_cmd]) {
    [self.inner webView:webView decidePolicyForNavigationResponse:response decisionHandler:decisionHandler];
  } else {
    decisionHandler(WKNavigationResponsePolicyAllow);
  }
}

- (void)dealloc {
  if (self.releaseContext != NULL) self.releaseContext(self.context);
}

@end

static char kGuardKey;

void mng_install(void *view, mng_decide decide, mng_release release, void *context) {
  WKWebView *webView = (__bridge WKWebView *)view;
  MNGGuard *guard = [[MNGGuard alloc] init];
  guard.inner = webView.navigationDelegate;
  guard.decide = decide;
  guard.releaseContext = release;
  guard.context = context;
  // The view keeps only a weak reference to its delegate; it keeps the guard here.
  objc_setAssociatedObject(webView, &kGuardKey, guard, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  webView.navigationDelegate = guard;
}
