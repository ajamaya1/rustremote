// Drives the app in the simulator from a script, with real touch events, where
// Xcode's own UI tests can't run. Loaded into the simulator's copy by run.sh;
// it is not part of the Xcode project, so never of the app itself.
#import <UIKit/UIKit.h>
#import <arpa/inet.h>
#import <dlfcn.h>
#import <dns_sd.h>
#import <ifaddrs.h>
#import <net/if.h>
#import <mach/mach_time.h>
#import <objc/message.h>
#import <objc/runtime.h>

@interface UITouch (Private)
- (void)setWindow:(UIWindow *)w;
- (void)setView:(UIView *)v;
- (void)setTapCount:(NSUInteger)n;
- (void)setPhase:(UITouchPhase)p;
- (void)setTimestamp:(NSTimeInterval)t;
- (void)_setLocationInWindow:(CGPoint)p resetPrevious:(BOOL)r;
- (void)_setIsFirstTouchForView:(BOOL)f;
- (void)_setHidEvent:(CFTypeRef)e;
@end
@interface UIEvent (Private)
- (void)_clearTouches;
- (void)_setHIDEvent:(CFTypeRef)e;
- (void)_addTouch:(UITouch *)t forDelayedDelivery:(BOOL)d;
@end
@interface UIApplication (Private)
- (UIEvent *)_touchesEvent;
@end
@interface NSObject (Automation)
- (NSArray *)automationElements;
@end

static void after(double s, dispatch_block_t f) { dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(s * NSEC_PER_SEC)), dispatch_get_main_queue(), f); }
static NSString *folder;
static void say(NSString *s) {
    NSFileHandle *f = [NSFileHandle fileHandleForWritingAtPath:[folder stringByAppendingPathComponent:@"walk.log"]];
    [f seekToEndOfFile];
    [f writeData:[[s stringByAppendingString:@"\n"] dataUsingEncoding:NSUTF8StringEncoding]];
}

// ---- touches

static CFTypeRef hid(NSArray<UITouch *> *touches) {
    typedef struct { uint32_t lo, hi; } Time;
    static CFTypeRef (*hand)(CFAllocatorRef, Time, uint32_t, uint32_t, uint32_t, uint32_t, uint32_t, double, double, double, double, double, Boolean, Boolean, uint32_t);
    static CFTypeRef (*finger)(CFAllocatorRef, Time, uint32_t, uint32_t, uint32_t, double, double, double, double, double, Boolean, Boolean, uint32_t);
    static void (*append)(CFTypeRef, CFTypeRef, uint32_t);
    static void (*set)(CFTypeRef, uint32_t, CFIndex);
    if (!hand) {
        void *kit = dlopen("/System/Library/Frameworks/IOKit.framework/IOKit", RTLD_NOW);
        hand = dlsym(kit, "IOHIDEventCreateDigitizerEvent");
        finger = dlsym(kit, "IOHIDEventCreateDigitizerFingerEvent");
        append = dlsym(kit, "IOHIDEventAppendEvent");
        set = dlsym(kit, "IOHIDEventSetIntegerValue");
    }
    uint64_t now = mach_absolute_time();
    Time t = { (uint32_t)now, (uint32_t)(now >> 32) };
    CFTypeRef h = hand(NULL, t, 3, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0);
    set(h, 0xB0019, 1);
    uint32_t i = 0;
    for (UITouch *u in touches) {
        CGPoint p = [u locationInView:nil];
        BOOL down = u.phase != UITouchPhaseEnded;
        CFTypeRef f = finger(NULL, t, ++i, 2, u.phase == UITouchPhaseMoved ? 4 : 3, p.x, p.y, 0, 0, 0, down, down, 0);
        set(f, 0xB0019, 1);
        append(h, f, 0);
        CFRelease(f);
    }
    return h;
}

static void sendTouches(NSArray<UITouch *> *touches, UITouchPhase phase) {
    for (UITouch *u in touches) {
        [u setPhase:phase];
        [u setTimestamp:NSProcessInfo.processInfo.systemUptime];
    }
    CFTypeRef h = hid(touches);
    UIEvent *e = [UIApplication.sharedApplication _touchesEvent];
    [e _clearTouches];
    [e _setHIDEvent:h];
    for (UITouch *u in touches) {
        [u _setHidEvent:h];
        [e _addTouch:u forDelayedDelivery:NO];
    }
    [UIApplication.sharedApplication sendEvent:e];
    CFRelease(h);
}

static NSArray<UIWindow *> *windows(void) {
    NSMutableArray *all = [NSMutableArray array];
    for (UIScene *s in UIApplication.sharedApplication.connectedScenes)
        if ([s isKindOfClass:UIWindowScene.class]) [all addObjectsFromArray:((UIWindowScene *)s).windows];
    [all sortUsingComparator:^(UIWindow *a, UIWindow *b) { return a.windowLevel < b.windowLevel ? NSOrderedAscending : a.windowLevel > b.windowLevel ? NSOrderedDescending : NSOrderedSame; }];
    return all;
}

/// Fingers go from `from` to `to` (points on the screen) in `time` seconds.
static void touch(NSArray<NSValue *> *from, NSArray<NSValue *> *to, double time, int taps, dispatch_block_t done) {
    NSMutableArray *touches = [NSMutableArray array];
    for (NSValue *v in from) {
        CGPoint p = v.CGPointValue;
        UIWindow *w = nil;
        UIView *hit = nil;
        for (UIWindow *x in windows().reverseObjectEnumerator)
            if (!x.hidden && (hit = [x hitTest:[x convertPoint:p fromCoordinateSpace:x.screen.coordinateSpace] withEvent:nil])) { w = x; break; }
        if (!w) { say(@"  nothing there"); return done(); }
        UITouch *u = [UITouch new];
        [u setWindow:w];
        [u setTapCount:taps];
        [u _setLocationInWindow:[w convertPoint:p fromCoordinateSpace:w.screen.coordinateSpace] resetPrevious:YES];
        [u setView:hit];
        [u _setIsFirstTouchForView:YES];
        [touches addObject:u];
    }
    sendTouches(touches, UITouchPhaseBegan);
    int steps = MAX(1, (int)(time / 0.016));
    __block int n = 0;
    __block __weak dispatch_block_t again;
    dispatch_block_t step = ^{
        if (++n > steps) {
            sendTouches(touches, UITouchPhaseEnded);
            return after(0.05, done);
        }
        if (![from isEqual:to]) {
            [touches enumerateObjectsUsingBlock:^(UITouch *u, NSUInteger i, BOOL *stop) {
                CGPoint a = from[i].CGPointValue, b = to[i].CGPointValue;
                double k = (double)n / steps;
                [u _setLocationInWindow:[u.window convertPoint:CGPointMake(a.x + (b.x - a.x) * k, a.y + (b.y - a.y) * k) fromCoordinateSpace:u.window.screen.coordinateSpace] resetPrevious:NO];
            }];
            sendTouches(touches, UITouchPhaseMoved);
        }
        after(0.016, again);
    };
    again = step;
    after(0.016, step);
}

// ---- finding things by name

static void visit(NSObject *o, NSHashTable *seen, NSMutableArray *found) {
    if (!o || [seen containsObject:o]) return;
    [seen addObject:o];
    if ([o isKindOfClass:UIView.class] && (((UIView *)o).hidden || ((UIView *)o).alpha < 0.01)) return;
    if (o.accessibilityLabel.length || [o isKindOfClass:UITextField.class] || [o isKindOfClass:UITextView.class]) [found addObject:o];
    NSMutableArray *next = [NSMutableArray array];
    if ([o isKindOfClass:UIView.class]) [next addObjectsFromArray:((UIView *)o).subviews];
    if (o.accessibilityElements) [next addObjectsFromArray:o.accessibilityElements];
    if ([o respondsToSelector:@selector(automationElements)] && o.automationElements) [next addObjectsFromArray:o.automationElements];
    NSInteger n = o.accessibilityElementCount;
    if (n != NSNotFound) for (NSInteger i = 0; i < MIN(n, 500); i++) { id x = [o accessibilityElementAtIndex:i]; if (x) [next addObject:x]; }
    for (NSObject *x in next) visit(x, seen, found);
}

static NSArray *everything(void) {
    NSMutableArray *found = [NSMutableArray array];
    NSHashTable *seen = [NSHashTable hashTableWithOptions:NSPointerFunctionsObjectPointerPersonality];
    for (UIWindow *w in windows().reverseObjectEnumerator) if (!w.hidden) visit(w, seen, found);
    return found;
}

static NSString *nameOf(NSObject *o) {
    if ([o isKindOfClass:UITextField.class]) return ((UITextField *)o).placeholder ?: @"";
    return o.accessibilityLabel ?: @"";
}

/// Looks in what is in front first: the topmost window, and its last sheet.
static NSObject *find(NSString *name) {
    CGRect screen = UIScreen.mainScreen.bounds;
    NSMutableArray<UIView *> *places = [NSMutableArray array];
    for (UIWindow *w in windows().reverseObjectEnumerator) {
        if (w.hidden) continue;
        UIViewController *front = w.rootViewController;
        while (front.presentedViewController && !front.presentedViewController.isBeingDismissed) front = front.presentedViewController;
        if (front.viewIfLoaded) [places addObject:front.view];
        [places addObject:w];
    }
    for (UIView *place in places) {
        NSMutableArray *found = [NSMutableArray array];
        visit(place, [NSHashTable hashTableWithOptions:NSPointerFunctionsObjectPointerPersonality], found);
        NSObject *part = nil;
        for (NSObject *o in found) {
            CGRect f = o.accessibilityFrame;
            if (CGRectIsEmpty(f) || !CGRectContainsPoint(screen, CGPointMake(CGRectGetMidX(f), CGRectGetMidY(f)))) continue;
            if ([nameOf(o) isEqualToString:name]) return o;
            if (!part && [nameOf(o) hasPrefix:name]) part = o;
        }
        if (part) return part;
    }
    return nil;
}

static UIResponder *first(UIView *v) {
    if (v.isFirstResponder) return v;
    for (UIView *s in v.subviews) { UIResponder *r = first(s); if (r) return r; }
    return nil;
}

// ---- a world of its own: nothing real is asked, and nothing real is seen

static BOOL vpn = NO;

/// The simulator has this Mac's own network. Tailscale is on or off as the
/// script says, whatever it is here.
static int my_getifaddrs(struct ifaddrs **list) {
    int r = getifaddrs(list);
    if (r) return r;
    BOOL given = NO;
    for (struct ifaddrs **at = list; *at;) {
        struct ifaddrs *a = *at;
        if (!strncmp(a->ifa_name, "utun", 4)) { *at = a->ifa_next; continue; }
        if (vpn && !given && a->ifa_addr && a->ifa_addr->sa_family == AF_INET6) {
            inet_pton(AF_INET6, "fd7a:115c:a1e0::1", &((struct sockaddr_in6 *)a->ifa_addr)->sin6_addr);
            given = YES;
        }
        at = &a->ifa_next;
    }
    return r;
}

/// Only the made-up computers, never those really around. Announce them on this
/// Mac alone: dns-sd -i lo0 -P "Den Mac" _rfb._tcp local 5998 den.local 127.0.0.1
static DNSServiceErrorType my_resolve(DNSServiceRef *ref, DNSServiceFlags flags, uint32_t interface, const char *name, const char *type, const char *domain, DNSServiceResolveReply call, void *context) {
    if (![@[ @"Den Mac", @"Garage Pi", @"Studio" ] containsObject:@(name)]) return kDNSServiceErr_NoSuchName;
    return DNSServiceResolve(ref, flags, interface, name, type, domain, call, context);
}

__attribute__((used, section("__DATA,__interpose"))) static struct { const void *mine, *real; } swapped[] = {
    { (const void *)my_getifaddrs, (const void *)getifaddrs },
    { (const void *)my_resolve, (const void *)DNSServiceResolve },
};

/// Every web request ends here. The key says what Tailscale answers.
@interface FakeWeb : NSURLProtocol
@end
@implementation FakeWeb
+ (BOOL)canInitWithRequest:(NSURLRequest *)r { return YES; }
+ (NSURLRequest *)canonicalRequestForRequest:(NSURLRequest *)r { return r; }
- (void)stopLoading {}
- (void)startLoading {
    NSMutableData *body = [NSMutableData data];
    NSInputStream *in = self.request.HTTPBodyStream;
    [in open];
    uint8_t part[1024];
    for (NSInteger n; (n = [in read:part maxLength:sizeof part]) > 0;) [body appendBytes:part length:n];
    if (self.request.HTTPBody) [body appendData:self.request.HTTPBody];
    NSString *asked = [[NSString alloc] initWithData:body encoding:NSUTF8StringEncoding] ?: @"";
    NSString *url = self.request.URL.absoluteString, *answer = @"{}";
    NSInteger status = 200;
    if ([url isEqualToString:@"https://api.tailscale.com/api/v2/oauth/token"]) {
        if ([asked containsString:@"kGONE"]) status = 401;
        if ([asked containsString:@"kNOREAD"]) status = 403;
        answer = @"{\"access_token\":\"pass\",\"expires_in\":3600}";
    } else if ([url isEqualToString:@"https://api.tailscale.com/api/v2/tailnet/-/devices"]) {
        answer = [NSString stringWithContentsOfFile:[@(getenv("WALK_DIR")) stringByAppendingPathComponent:@"devices.json"] encoding:NSUTF8StringEncoding error:nil];
    } else status = 404;
    NSHTTPURLResponse *r = [[NSHTTPURLResponse alloc] initWithURL:self.request.URL statusCode:status HTTPVersion:@"HTTP/1.1" headerFields:nil];
    // As slow as the real one, so that "checking" can be seen.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC / 2), dispatch_get_global_queue(0, 0), ^{
        [self.client URLProtocol:self didReceiveResponse:r cacheStoragePolicy:NSURLCacheStorageNotAllowed];
        [self.client URLProtocol:self didLoadData:[answer dataUsingEncoding:NSUTF8StringEncoding]];
        [self.client URLProtocolDidFinishLoading:self];
    });
}
@end

static void fakeWeb(void) {
    Method m = class_getClassMethod(NSURLSessionConfiguration.class, @selector(ephemeralSessionConfiguration));
    id (*real)(id, SEL) = (void *)method_getImplementation(m);
    method_setImplementation(m, imp_implementationWithBlock(^(id me) {
        NSURLSessionConfiguration *c = real(me, @selector(ephemeralSessionConfiguration));
        c.protocolClasses = @[ FakeWeb.class ];
        return c;
    }));
}

static UIView *kindOf(UIView *v, NSString *name) {
    if ([NSStringFromClass(v.class) containsString:name]) return v;
    for (UIView *s in v.subviews.reverseObjectEnumerator) { UIView *f = kindOf(s, name); if (f) return f; }
    return nil;
}

// ---- the script: one command per line, words split by "|"

static void run(NSArray<NSString *> *lines, NSUInteger at, int tries) {
    if (at >= lines.count) return say(@"DONE");
    NSArray<NSString *> *w = [lines[at] componentsSeparatedByString:@"|"];
    NSString *what = w[0], *arg = w.count > 1 ? w[1] : @"";
    dispatch_block_t next = ^{ after(0.35, ^{ run(lines, at + 1, 0); }); };
    double (^num)(int) = ^(int i) { return i < (int)w.count ? w[i].doubleValue : 0; };
    if (!tries) say(lines[at]);
    if (!what.length || [what hasPrefix:@"#"]) return next();
    if ([what isEqualToString:@"tap"] || [what isEqualToString:@"wait"] || [what isEqualToString:@"doubletap"]) {
        NSObject *o = find(arg);
        if (!o) {
            if (tries < 100) return after(0.1, ^{ run(lines, at, tries + 1); });
            NSMutableArray *names = [NSMutableArray array];
            for (NSObject *x in everything()) [names addObject:nameOf(x)];
            say([NSString stringWithFormat:@"FAILED: no \"%@\" in: %@", arg, [names componentsJoinedByString:@" / "]]);
            return;
        }
        if ([what isEqualToString:@"wait"]) return next();
        NSArray *p = @[ @(o.accessibilityActivationPoint) ]; // on a switch: not its text
        // SwiftUI's buttons ignore made-up touches; this is how VoiceOver presses them.
        if ([what isEqualToString:@"tap"] && ![o conformsToProtocol:@protocol(UITextInput)] && [o accessibilityActivate]) return next();
        if ([what isEqualToString:@"tap"]) return touch(p, p, 0.05, 1, next);
        return touch(p, p, 0.05, 1, ^{ after(0.05, ^{ touch(p, p, 0.05, 2, next); }); });
    }
    if ([what isEqualToString:@"pick"]) { // the choice of a file is another program's: answer for it
        for (UIWindow *x in windows()) for (UIViewController *c = x.rootViewController; c; c = c.presentedViewController)
            if ([c isKindOfClass:UIDocumentPickerViewController.class]) {
                UIDocumentPickerViewController *p = (id)c;
                id<UIDocumentPickerDelegate> d = p.delegate;
                NSURL *file = [NSURL fileURLWithPath:[@(getenv("WALK_DIR")) stringByAppendingPathComponent:arg]];
                [p.presentingViewController dismissViewControllerAnimated:YES completion:^{ [d documentPicker:p didPickDocumentsAtURLs:@[ file ]]; next(); }];
                return;
            }
        if (tries >= 50) return say(@"FAILED: no choice of files");
        return after(0.1, ^{ run(lines, at, tries + 1); });
    }
    if ([what isEqualToString:@"turn"]) {
        UIInterfaceOrientationMask m = [arg isEqualToString:@"side"] ? UIInterfaceOrientationMaskLandscapeRight : UIInterfaceOrientationMaskPortrait;
        for (UIScene *x in UIApplication.sharedApplication.connectedScenes) if ([x isKindOfClass:UIWindowScene.class])
            [(UIWindowScene *)x requestGeometryUpdateWithPreferences:[[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:m]
                errorHandler:^(NSError *e) { say([NSString stringWithFormat:@"not turned: %@", e.localizedDescription]); }];
        return next();
    }
    if ([what isEqualToString:@"vpn"]) {
        vpn = [arg isEqualToString:@"on"];
        return next();
    }
    if ([what isEqualToString:@"link"]) { // a made-up key: the list, without a way to sign in
        typedef struct { const char *at; size_t length; } Text;
        typedef struct { int32_t status; uint8_t *at; size_t length; } Reply;
        Reply (*set)(Text) = dlsym(RTLD_DEFAULT, "rr_tailnet_set_key");
        if (!set) return say(@"FAILED: can't reach the core");
        set((Text){ arg.UTF8String, strlen(arg.UTF8String) });
        return next();
    }
    if ([what isEqualToString:@"narrow"]) { // about as beside another app
        for (UIWindow *x in windows()) if ([x.rootViewController.view.window isEqual:x] && x.windowLevel == UIWindowLevelNormal) {
            CGRect f = x.windowScene.coordinateSpace.bounds;
            BOOL on = ![arg isEqualToString:@"off"];
            if (on) x.traitOverrides.horizontalSizeClass = UIUserInterfaceSizeClassCompact;
            else [x.traitOverrides removeTrait:UITraitHorizontalSizeClass.class];
            x.frame = on ? CGRectMake(0, 0, 375, f.size.height) : f;
        }
        return next();
    }
    if ([what isEqualToString:@"gone"]) {
        if (!find(arg)) return next();
        if (tries >= 100) return say(@"FAILED: still there");
        return after(0.1, ^{ run(lines, at, tries + 1); });
    }
    if ([what isEqualToString:@"type"] || [what isEqualToString:@"insert"] || [what isEqualToString:@"delete"]) {
        UIResponder *r = nil;
        for (UIWindow *x in windows().reverseObjectEnumerator) if ((r = first(x))) break;
        if ([r isKindOfClass:UISearchBar.class]) r = ((UISearchBar *)r).searchTextField;
        if (![r conformsToProtocol:@protocol(UIKeyInput)]) { // the first keyboard takes its time, and may miss the tap
            static int again = 0;
            if (tries < 30) return after(0.1, ^{ run(lines, at, tries + 1); });
            if (at && again++ < 3 && [lines[at - 1] hasPrefix:@"tap|"]) return run(lines, at - 1, 0);
            return say([NSString stringWithFormat:@"FAILED: nowhere to type (%@)", r]);
        }
        if ([what isEqualToString:@"delete"]) {
            for (int i = 0; i < arg.intValue; i++) [(id<UIKeyInput>)r deleteBackward];
            return next();
        }
        if ([what isEqualToString:@"insert"]) { // in one piece, as dictation does
            [(id<UIKeyInput>)r insertText:arg];
            return next();
        }
        for (NSUInteger i = 0; i < arg.length; i++) [(id<UIKeyInput>)r insertText:[arg substringWithRange:NSMakeRange(i, 1)]];
        return next();
    }
    if ([what isEqualToString:@"hide"]) {
        for (UIWindow *x in windows()) [x endEditing:YES];
        return next();
    }
    // touch|seconds|x|y|x2|y2[|x|y|x2|y2]: parts of the screen from 0 to 1
    if ([what isEqualToString:@"touch"]) {
        NSMutableArray *a = [NSMutableArray array], *b = [NSMutableArray array];
        CGSize s = UIScreen.mainScreen.bounds.size;
        for (int i = 2; i + 3 < (int)w.count; i += 4) {
            [a addObject:@(CGPointMake(num(i) * s.width, num(i + 1) * s.height))];
            [b addObject:@(CGPointMake(num(i + 2) * s.width, num(i + 3) * s.height))];
        }
        return touch(a, b, num(1), 1, next);
    }
    if ([what isEqualToString:@"memory"]) { // the system is short of it
        [UIApplication.sharedApplication performSelector:NSSelectorFromString(@"_performMemoryWarning")];
        return next();
    }
    if ([what isEqualToString:@"battery"]) { // battery|low: Low Power Mode, which a simulator doesn't have
        BOOL low = [arg isEqualToString:@"low"];
        method_setImplementation(class_getInstanceMethod(object_getClass(NSProcessInfo.processInfo), @selector(isLowPowerModeEnabled)),
                                 imp_implementationWithBlock(^BOOL(id x) { return low; }));
        [NSNotificationCenter.defaultCenter postNotificationName:NSProcessInfoPowerStateDidChangeNotification object:nil];
        return next();
    }
    if ([what isEqualToString:@"heat"]) { // heat|0 to heat|3
        NSInteger heat = arg.integerValue;
        method_setImplementation(class_getInstanceMethod(object_getClass(NSProcessInfo.processInfo), @selector(thermalState)),
                                 imp_implementationWithBlock(^NSInteger(id x) { return heat; }));
        [NSNotificationCenter.defaultCenter postNotificationName:NSProcessInfoThermalStateDidChangeNotification object:nil];
        return next();
    }
    if ([what isEqualToString:@"note"]) { // into the figures, see LiveMeasure
        NSFileHandle *f = [NSFileHandle fileHandleForWritingAtPath:@(getenv("RR_FIGURES") ?: "")];
        [f seekToEndOfFile];
        [f writeData:[[NSString stringWithFormat:@"-- %@\n", arg] dataUsingEncoding:NSUTF8StringEncoding]];
        return next();
    }
    if ([what isEqualToString:@"sleep"]) return after(num(1), next);
    if ([what isEqualToString:@"names"]) {
        for (NSObject *x in everything()) say([NSString stringWithFormat:@"  %@ %@", nameOf(x), NSStringFromCGRect(x.accessibilityFrame)]);
        return next();
    }
    // Anything else is for run.sh, which answers by removing the file.
    NSString *ask = [folder stringByAppendingPathComponent:@"ask"];
    if (!tries) [lines[at] writeToFile:ask atomically:YES encoding:NSUTF8StringEncoding error:nil];
    else if (![NSFileManager.defaultManager fileExistsAtPath:ask]) return next();
    after(0.1, ^{ run(lines, at, tries + 1); });
}

/// Not before the app is in front: a new install takes its time.
static void begin(void) {
    after(1.5, ^{
        if (UIApplication.sharedApplication.applicationState != UIApplicationStateActive) return begin();
        NSString *s = [NSString stringWithContentsOfFile:[folder stringByAppendingPathComponent:@"script"] encoding:NSUTF8StringEncoding error:nil];
        run([[s stringByTrimmingCharactersInSet:NSCharacterSet.newlineCharacterSet] componentsSeparatedByString:@"\n"], 0, 0);
    });
}

__attribute__((constructor)) static void start(void) {
    fakeWeb();
    folder = @(getenv("WALK_DIR") ?: "");
    if (!folder.length) return;
    void *ax = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW);
    void (*automate)(int) = dlsym(ax, "_AXSSetAutomationEnabled");
    if (automate) automate(1);
    begin();
}
