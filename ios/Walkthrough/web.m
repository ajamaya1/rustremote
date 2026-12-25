// For walk.m: looks into the web pages of the app, and gives them a page of
// our own in place of Microsoft's. In the simulator only.
#import <WebKit/WebKit.h>
#import <objc/runtime.h>

@interface UIApplication (Keys)
- (void)_enqueueHIDEvent:(CFTypeRef)e;
@end
@interface UIWindow (Keys)
- (uint32_t)_contextId;
@end
@interface WKWebView (Tests)
- (void)_killWebContentProcessAndResetState;
@end

static NSString *standIn; // the page, or nil: everything comes from the internet
static NSMutableArray *asked; // the addresses that were to be loaded
static WKNavigation *(*reallyLoad)(id, SEL, NSURLRequest *);
static WKNavigation *(*reallyReload)(id, SEL);

static WKNavigation *load(WKWebView *v, SEL s, NSURLRequest *r) {
    [asked addObject:r.URL.absoluteString];
    if (!standIn) return reallyLoad(v, s, r);
    NSString *page = [standIn stringByReplacingOccurrencesOfString:@"$URL" withString:r.URL.absoluteString];
    return [v loadSimulatedRequest:r responseHTMLString:page];
}
static WKNavigation *reload(WKWebView *v, SEL s) {
    return standIn ? load(v, s, [NSURLRequest requestWithURL:v.URL]) : reallyReload(v, s);
}

static void prepareWeb(void) {
    asked = [NSMutableArray array];
    const char *file = getenv("WALK_PAGE");
    if (file && *file) standIn = [NSString stringWithContentsOfFile:[@(getenv("WALK_DIR")) stringByAppendingPathComponent:@(file)] encoding:NSUTF8StringEncoding error:nil];
    Method l = class_getInstanceMethod(WKWebView.class, @selector(loadRequest:)), r = class_getInstanceMethod(WKWebView.class, @selector(reload));
    reallyLoad = (void *)method_setImplementation(l, (IMP)load);
    reallyReload = (void *)method_setImplementation(r, (IMP)reload);
}

static void webViews(UIView *v, NSMutableArray *found) {
    if ([v isKindOfClass:WKWebView.class]) return [found addObject:v];
    for (UIView *s in v.subviews) webViews(s, found);
}
static NSArray<WKWebView *> *allWebViews(void) {
    NSMutableArray *found = [NSMutableArray array];
    for (UIWindow *w in windows()) webViews(w, found);
    return found;
}

/// A key of a real keyboard: down and up, held keys around it.
static void hardwareKey(NSArray<NSNumber *> *held, uint16_t usage) {
    static CFTypeRef (*key)(CFAllocatorRef, uint64_t, uint32_t, uint32_t, Boolean, uint32_t);
    static void (*address)(CFTypeRef, uint32_t, Boolean, Boolean, CFStringRef, CFTimeInterval, float);
    if (!key) {
        key = dlsym(dlopen("/System/Library/Frameworks/IOKit.framework/IOKit", RTLD_NOW), "IOHIDEventCreateKeyboardEvent");
        address = dlsym(dlopen("/System/Library/PrivateFrameworks/BackBoardServices.framework/BackBoardServices", RTLD_NOW), "BKSHIDEventSetDigitizerInfo");
    }
    void (^one)(uint16_t, BOOL) = ^(uint16_t u, BOOL down) {
        CFTypeRef e = key(NULL, mach_absolute_time(), 7, u, down, 0);
        UIWindow *front = nil;
        for (UIWindow *w in windows()) if (w.isKeyWindow) front = w;
        address(e, front._contextId, false, false, NULL, 0, 0);
        [UIApplication.sharedApplication _enqueueHIDEvent:e];
        CFRelease(e);
    };
    for (NSNumber *h in held) one(h.unsignedShortValue, YES);
    one(usage, YES);
    one(usage, NO);
    for (NSNumber *h in held.reverseObjectEnumerator) one(h.unsignedShortValue, NO);
}

/// The commands for pages. False: not one of them.
///   js|script|text      its result starts with that text, now or within 10 s
///   popjs|script|text   the same in the newest small window
///   key|usage|held,...  keys by their USB numbers
///   crash               ends the page's process, as iPadOS does for memory
///   stores|n            so many kept sign-ins are on this iPad
///   asked|text          the last address the app wanted starts with this
///   windows|n           so many web views are on the screen
static BOOL web(NSArray<NSString *> *w, int tries, dispatch_block_t next, dispatch_block_t again) {
    NSString *what = w[0], *arg = w.count > 1 ? w[1] : @"", *want = w.count > 2 ? w[2] : @"";
    void (^check)(NSString *, BOOL) = ^(NSString *got, BOOL ok) {
        if (ok) { say([NSString stringWithFormat:@"  = %@%@", got, tries > 20 ? [NSString stringWithFormat:@" (after %d tries)", tries] : @""]); return next(); }
        // WebKit lets go of a closed page in its own time; the app tries again every second.
        if (tries >= ([what isEqualToString:@"stores"] ? 900 : 100)) return say([NSString stringWithFormat:@"FAILED: got \"%@\"", got]);
        after(0.1, again);
    };
    if ([what isEqualToString:@"js"] || [what isEqualToString:@"popjs"]) {
        WKWebView *v = [what isEqualToString:@"js"] ? allWebViews().firstObject : allWebViews().lastObject;
        if (!v) return check(@"no page", NO), YES;
        // `again` would click twice: a script that does something has no text to wait for.
        [v evaluateJavaScript:arg completionHandler:^(id r, NSError *e) {
            NSString *got = e ? [NSString stringWithFormat:@"%@ %@", e.localizedDescription, e.userInfo[@"WKJavaScriptExceptionMessage"]] : [NSString stringWithFormat:@"%@", r];
            check(got, w.count < 3 || [got hasPrefix:want]);
        }];
        return YES;
    }
    if ([what isEqualToString:@"key"]) {
        NSMutableArray *held = [NSMutableArray array];
        for (NSString *h in [want componentsSeparatedByString:@","]) if (h.length) [held addObject:@(h.intValue)];
        hardwareKey(held, arg.intValue);
        return next(), YES;
    }
    if ([what isEqualToString:@"crash"]) return [allWebViews().firstObject _killWebContentProcessAndResetState], next(), YES;
    if ([what isEqualToString:@"stores"]) {
        [WKWebsiteDataStore fetchAllDataStoreIdentifiers:^(NSArray<NSUUID *> *all) { check(@(all.count).stringValue, (int)all.count == arg.intValue); }];
        return YES;
    }
    if ([what isEqualToString:@"windows"]) return check(@(allWebViews().count).stringValue, (int)allWebViews().count == arg.intValue), YES;
    if ([what isEqualToString:@"asked"]) return check(asked.lastObject ?: @"nothing", [asked.lastObject hasPrefix:arg]), YES;
    return NO;
}
