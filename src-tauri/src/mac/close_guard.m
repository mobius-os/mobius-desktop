// Says when a page closes its own window (window.close(), by the page or by
// the one that opened it). WKWebView leaves closing it to the app, and Tauri's
// UI delegate doesn't listen, so the window would stay, empty. This sits in
// front of that delegate and hands everything else on unchanged.
// A plain C interface for the Rust side (platform.rs); main thread only.

#import <WebKit/WebKit.h>
#import <objc/runtime.h>

typedef void (*mcg_closed)(void *context);
typedef void (*mcg_release)(void *context);

@interface MCGGuard : NSObject <WKUIDelegate>
@property(nonatomic, strong) id<WKUIDelegate> inner;
@property(nonatomic) mcg_closed closed;
@property(nonatomic) mcg_release releaseContext;
@property(nonatomic) void *context;
@end

@implementation MCGGuard

- (BOOL)respondsToSelector:(SEL)selector {
  return [super respondsToSelector:selector] || [self.inner respondsToSelector:selector];
}

- (id)forwardingTargetForSelector:(SEL)selector {
  return [self.inner respondsToSelector:selector] ? self.inner : nil;
}

- (void)webViewDidClose:(WKWebView *)webView {
  self.closed(self.context);
}

- (void)dealloc {
  if (self.releaseContext != NULL) self.releaseContext(self.context);
}

@end

static char kGuardKey;

void mcg_install(void *view, mcg_closed closed, mcg_release release, void *context) {
  WKWebView *webView = (__bridge WKWebView *)view;
  MCGGuard *guard = [[MCGGuard alloc] init];
  guard.inner = webView.UIDelegate;
  guard.closed = closed;
  guard.releaseContext = release;
  guard.context = context;
  // The view keeps only a weak reference to its delegate; it keeps the guard here.
  objc_setAssociatedObject(webView, &kGuardKey, guard, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  webView.UIDelegate = guard;
}
