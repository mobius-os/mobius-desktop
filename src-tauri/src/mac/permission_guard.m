// Decides the camera and microphone by the site that asks for them. WKWebView
// tells the app which site and frame ask, and Tauri's permission check sees
// only what is asked for (and grants it when there is no check at all). So
// this sits in front of Tauri's UI delegate: it answers that one question and
// hands everything else on unchanged.
// A plain C interface for the Rust side (platform.rs); main thread only.

#import <WebKit/WebKit.h>
#import <objc/runtime.h>
#include <stdbool.h>

// Returns whether the site at `requester` (an address such as
// "https://host:port/") may use `kind`: 0 the microphone, 1 the camera.
typedef bool (*mpg_allow)(void *context, int kind, const char *requester);
typedef void (*mpg_release)(void *context);

@interface MPGGuard : NSObject <WKUIDelegate>
@property(nonatomic, strong) id<WKUIDelegate> inner;
@property(nonatomic) mpg_allow allow;
@property(nonatomic) mpg_release releaseContext;
@property(nonatomic) void *context;
@end

// The address of a site, or nil when it has none (a blank or opaque page).
static NSString *MPGAddress(WKSecurityOrigin *origin) {
  if (origin == nil || origin.protocol.length == 0 || origin.host.length == 0) return nil;
  NSString *host = [origin.host containsString:@":"] ? [NSString stringWithFormat:@"[%@]", origin.host] : origin.host;
  if (origin.port == 0) return [NSString stringWithFormat:@"%@://%@/", origin.protocol, host];
  return [NSString stringWithFormat:@"%@://%@:%ld/", origin.protocol, host, (long)origin.port];
}

@implementation MPGGuard

- (BOOL)respondsToSelector:(SEL)selector {
  return [super respondsToSelector:selector] || [self.inner respondsToSelector:selector];
}

- (id)forwardingTargetForSelector:(SEL)selector {
  return [self.inner respondsToSelector:selector] ? self.inner : nil;
}

- (BOOL)site:(WKSecurityOrigin *)origin mayUseMicrophone:(BOOL)microphone camera:(BOOL)camera {
  NSString *address = MPGAddress(origin);
  if (address == nil) return NO;
  const char *requester = address.UTF8String;
  return (!microphone || self.allow(self.context, 0, requester)) && (!camera || self.allow(self.context, 1, requester));
}

// Both the site asking and the frame it asks from must be allowed: a frame
// of another site inside the workspace never is.
- (void)webView:(WKWebView *)webView
    requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
                          initiatedByFrame:(WKFrameInfo *)frame
                                      type:(WKMediaCaptureType)type
                           decisionHandler:(void (^)(WKPermissionDecision))decisionHandler API_AVAILABLE(macos(12.0)) {
  BOOL microphone = type == WKMediaCaptureTypeMicrophone || type == WKMediaCaptureTypeCameraAndMicrophone;
  BOOL camera = type == WKMediaCaptureTypeCamera || type == WKMediaCaptureTypeCameraAndMicrophone;
  BOOL allowed = (microphone || camera) && [self site:origin mayUseMicrophone:microphone camera:camera] &&
                 [self site:frame.securityOrigin mayUseMicrophone:microphone camera:camera];
  decisionHandler(allowed ? WKPermissionDecisionGrant : WKPermissionDecisionDeny);
}

- (void)dealloc {
  if (self.releaseContext != NULL) self.releaseContext(self.context);
}

@end

static char kGuardKey;

void mpg_install(void *view, mpg_allow allow, mpg_release release, void *context) {
  WKWebView *webView = (__bridge WKWebView *)view;
  MPGGuard *guard = [[MPGGuard alloc] init];
  guard.inner = webView.UIDelegate;
  guard.allow = allow;
  guard.releaseContext = release;
  guard.context = context;
  // The view keeps only a weak reference to its delegate; it keeps the guard here.
  objc_setAssociatedObject(webView, &kGuardKey, guard, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  webView.UIDelegate = guard;
}
