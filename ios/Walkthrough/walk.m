// Drives the app in the simulator from a script, with real touch events, where
// Xcode's own UI tests can't run. Loaded into the simulator's copy by run.sh;
// it is not part of the Xcode project, so never of the app itself.
#import <UIKit/UIKit.h>
#import <dlfcn.h>
#import <dns_sd.h>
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
        NSObject *part = nil, *heading = nil;
        BOOL keys = [NSStringFromClass((place.window ?: place).class) containsString:@"TextEffects"]; // its "Passwords" isn't "Password"
        for (NSObject *o in found) {
            CGRect f = o.accessibilityFrame;
            if (CGRectIsEmpty(f) || !CGRectContainsPoint(screen, CGPointMake(CGRectGetMidX(f), CGRectGetMidY(f)))) continue;
            if ([nameOf(o) isEqualToString:name]) {
                // "Export" is a heading as well as a button: the button is meant.
                if (!(o.accessibilityTraits & UIAccessibilityTraitHeader)) return o;
                if (!heading) heading = o;
            }
            if (!part && !keys && [nameOf(o) hasPrefix:name]) part = o;
        }
        if (heading) return heading;
        if (part) return part;
    }
    return nil;
}

static BOOL hasSheet(void) {
    for (UIWindow *w in windows()) if (w.rootViewController.presentedViewController) return YES;
    return NO;
}

static UIResponder *first(UIView *v) {
    if (v.isFirstResponder) return v;
    for (UIView *s in v.subviews) { UIResponder *r = first(s); if (r) return r; }
    return nil;
}

// ---- a world of its own: nothing real is asked, and nothing real is seen

/// Only the made-up computers, never those really around. Announce them on this
/// Mac alone: dns-sd -i lo0 -P "Den Mac" _rfb._tcp local 5998 den.local 127.0.0.1
static DNSServiceErrorType my_resolve(DNSServiceRef *ref, DNSServiceFlags flags, uint32_t interface, const char *name, const char *type, const char *domain, DNSServiceResolveReply call, void *context) {
    if (![@[ @"Den Mac", @"Garage Pi", @"Studio" ] containsObject:@(name)]) return kDNSServiceErr_NoSuchName;
    return DNSServiceResolve(ref, flags, interface, name, type, domain, call, context);
}

__attribute__((used, section("__DATA,__interpose"))) static struct { const void *mine, *real; } swapped[] = {
    { (const void *)my_resolve, (const void *)DNSServiceResolve },
};

/// The page to sign in to Tailscale is another program's, and nothing may tap
/// iPadOS's question before it. So this stands in for the sheet: it only notes
/// the address, for the command "page". Nothing else leaves this Mac: the app's
/// Tailscale is the made-up one, see run.sh.
@interface ASWebAuthenticationSession : NSObject
@property BOOL prefersEphemeralWebBrowserSession;
@end
static NSString *page = nil;
static id sheet = nil;
static void (^closed)(NSURL *, NSError *) = nil;

static void fakeSheet(void) {
    Class c = NSClassFromString(@"ASWebAuthenticationSession");
    SEL make = @selector(initWithURL:callbackURLScheme:completionHandler:), start = @selector(start), cancel = @selector(cancel);
    Method m = class_getInstanceMethod(c, make);
    id (*real)(id, SEL, NSURL *, NSString *, id) = (void *)method_getImplementation(m);
    method_setImplementation(m, imp_implementationWithBlock(^(id me, NSURL *url, NSString *scheme, id done) {
        page = url.absoluteString;
        closed = done;
        return real(me, make, url, scheme, done);
    }));
    method_setImplementation(class_getInstanceMethod(c, start), imp_implementationWithBlock(^BOOL(id me) {
        sheet = me;
        say([NSString stringWithFormat:@"  the sheet opens%@", [me prefersEphemeralWebBrowserSession] ? @", private" : @""]);
        return YES;
    }));
    method_setImplementation(class_getInstanceMethod(c, cancel), imp_implementationWithBlock(^(id me) {
        if (sheet == me) say(@"  the sheet closes by itself");
        sheet = nil;
    }));
}

static UIView *kindOf(UIView *v, NSString *name) {
    if ([NSStringFromClass(v.class) containsString:name]) return v;
    for (UIView *s in v.subviews.reverseObjectEnumerator) { UIView *f = kindOf(s, name); if (f) return f; }
    return nil;
}

#import "web.m"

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
        NSObject *o = find(arg) ?: tries > 60 ? find(arg.lowercaseString) : nil; // Tailscale may say "studio" for "Studio"
        if (!o) {
            // Further down in a sheet: a person would scroll there.
            if (tries && tries % 25 == 0 && tries < 100 && [what isEqualToString:@"tap"] && hasSheet()) {
                CGSize s = UIScreen.mainScreen.bounds.size;
                return touch(@[ @(CGPointMake(s.width / 2, s.height * 0.62)) ], @[ @(CGPointMake(s.width / 2, s.height * 0.4)) ], 0.4, 1, ^{ after(0.8, ^{ run(lines, at, tries + 1); }); });
            }
            if (tries < 100) return after(0.1, ^{ run(lines, at, tries + 1); });
            NSMutableArray *names = [NSMutableArray array];
            for (NSObject *x in everything()) [names addObject:nameOf(x)];
            say([NSString stringWithFormat:@"FAILED: no \"%@\" in: %@", arg, [names componentsJoinedByString:@" / "]]);
            return;
        }
        if ([what isEqualToString:@"wait"]) return next();
        CGPoint at = o.accessibilityActivationPoint; // on a switch: not its text
        CGRect f = o.accessibilityFrame;
        if (CGPointEqualToPoint(at, CGPointZero)) at = CGPointMake(CGRectGetMidX(f), CGRectGetMidY(f)); // some text fields say 0, 0
        NSArray *p = @[ @(at) ];
        // SwiftUI's buttons ignore made-up touches; this is how VoiceOver presses them.
        if ([what isEqualToString:@"tap"] && ![o conformsToProtocol:@protocol(UITextInput)]) {
            if ([o accessibilityActivate]) return next();
            // Perhaps one that only holds a keyboard shortcut, out of sight.
            if (o.accessibilityTraits & UIAccessibilityTraitNotEnabled) for (NSObject *x in everything()) if (x != o && [nameOf(x) isEqualToString:nameOf(o)] && ![x conformsToProtocol:@protocol(UITextInput)] && [x accessibilityActivate]) return next();
        }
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
    if ([what isEqualToString:@"save"]) { // where to save is another program's question too: put the file in the walk's folder
        for (UIWindow *x in windows()) for (UIViewController *c = x.rootViewController; c; c = c.presentedViewController)
            if ([c isKindOfClass:UIDocumentPickerViewController.class]) {
                UIDocumentPickerViewController *p = (id)c;
                id<UIDocumentPickerDelegate> d = p.delegate;
                NSFileManager *files = NSFileManager.defaultManager;
                NSURL *made = nil, *to = [NSURL fileURLWithPath:[@(getenv("WALK_DIR")) stringByAppendingPathComponent:arg]];
                for (NSURL *u in [files enumeratorAtURL:[NSURL fileURLWithPath:NSHomeDirectory()] includingPropertiesForKeys:nil options:0 errorHandler:nil])
                    if ([u.pathExtension isEqualToString:arg.pathExtension]) { say([@"  " stringByAppendingString:u.lastPathComponent]); made = u; }
                [files removeItemAtURL:to error:nil];
                if (!made || ![files copyItemAtURL:made toURL:to error:nil]) return say(@"FAILED: no file to save");
                [p.presentingViewController dismissViewControllerAnimated:YES completion:^{ [d documentPicker:p didPickDocumentsAtURLs:@[ to ]]; next(); }];
                return;
            }
        if (tries >= 300) return say(@"FAILED: nothing asks where to save"); // encrypting takes a while
        return after(0.1, ^{ run(lines, at, tries + 1); });
    }
    // What people do in Tailscale itself: net|online?name=x, see standin/run.
    // net|sign-in and net|cancel are about the page that the app shows.
    if ([what isEqualToString:@"net"]) {
        BOOL signs = [arg isEqualToString:@"sign-in"], cancels = [arg isEqualToString:@"cancel"];
        if ((signs || cancels) && !sheet) {
            if (tries >= 300) return say(@"FAILED: no page to sign in on");
            return after(0.1, ^{ run(lines, at, tries + 1); });
        }
        if (cancels) {
            sheet = nil;
            closed(nil, [NSError errorWithDomain:@"com.apple.AuthenticationServices.WebAuthenticationSession" code:1 userInfo:nil]);
            return next();
        }
        NSString *all = [NSString stringWithFormat:@"%s/test/%@%@", getenv("TAILSCALE_STAND_IN"), arg,
            signs ? [@"?page=" stringByAppendingString:[page stringByAddingPercentEncodingWithAllowedCharacters:NSCharacterSet.alphanumericCharacterSet]] : @""];
        [[NSURLSession.sharedSession dataTaskWithURL:[NSURL URLWithString:all] completionHandler:^(NSData *d, NSURLResponse *r, NSError *e) {
            BOOL ok = ((NSHTTPURLResponse *)r).statusCode == 200;
            dispatch_async(dispatch_get_main_queue(), ^{ ok ? next() : say([NSString stringWithFormat:@"FAILED: %@", e ?: @"the made-up Tailscale said no"]); });
        }] resume];
        return;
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
    if (web(w, tries, next, ^{ run(lines, at, tries + 1); })) return;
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
    fakeSheet();
    folder = @(getenv("WALK_DIR") ?: "");
    if (!folder.length) return;
    prepareWeb();
    void *ax = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW);
    void (*automate)(int) = dlsym(ax, "_AXSSetAutomationEnabled");
    if (automate) automate(1);
    begin();
}
