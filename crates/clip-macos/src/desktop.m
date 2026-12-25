#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <stdbool.h>
#include <unistd.h>

static void onMain(dispatch_block_t block) {
    if (NSThread.isMainThread) { @autoreleasepool { block(); } }
    else dispatch_sync(dispatch_get_main_queue(), block);
}

bool dt_prefer_chinese(void) {
    @autoreleasepool {
        NSString *tag = NSLocale.preferredLanguages.firstObject;
        return [tag isEqualToString:@"zh"] || [tag hasPrefix:@"zh-"];
    }
}

bool dt_trusted(void) { return AXIsProcessTrusted(); }

bool dt_drain_main_once(void) {
    if (!NSThread.isMainThread) return false;
    @autoreleasepool {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.005, true);
    }
    return true;
}

// NSWorkspace and NSRunningApplication support queries from the clipboard worker.
void *dt_front(char *name, size_t capacity, uint32_t *pid) {
    @autoreleasepool {
        NSRunningApplication *app = NSWorkspace.sharedWorkspace.frontmostApplication;
        pid_t process = app.processIdentifier;
        if (process <= 0) return NULL;
        *pid = (uint32_t)process;
        NSString *source = app.bundleIdentifier ?: app.executableURL.lastPathComponent ?: app.localizedName;
        if (![source getCString:name maxLength:capacity encoding:NSUTF8StringEncoding]) name[0] = 0;
        return (__bridge_retained void *)app;
    }
}

static bool matches(NSRunningApplication *app, uint32_t pid, const void *identity) {
    // launchDate is absent for apps started outside LaunchServices. AppKit's
    // equality test identifies the application instance even when a PID is reused.
    NSRunningApplication *expected = (__bridge NSRunningApplication *)identity;
    return expected && pid && pid != (uint32_t)getpid() && (uint32_t)app.processIdentifier == pid &&
        !app.terminated && [app isEqual:expected];
}

bool dt_foreground(uint32_t pid, const void *identity) {
    @autoreleasepool {
        if (!identity) return false;
        return matches(NSWorkspace.sharedWorkspace.frontmostApplication, pid, identity);
    }
}

bool dt_activate(uint32_t pid, const void *identity) {
    // A detached target has no AppKit identity and may have no running main loop.
    if (!identity) return false;
    __block bool ok = false;
    onMain(^{
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:(pid_t)pid];
        if (!matches(app, pid, identity)) return;
        NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
        if (matches(front, pid, identity)) { ok = true; return; }
        if (front && front.processIdentifier != getpid()) return;
        ok = [app activateWithOptions:0];
    });
    return ok;
}

bool dt_modifiers_held(void) {
    CGEventFlags flags = CGEventSourceFlagsState(kCGEventSourceStateCombinedSessionState);
    return (flags & (kCGEventFlagMaskShift | kCGEventFlagMaskControl |
                     kCGEventFlagMaskAlternate | kCGEventFlagMaskCommand)) != 0;
}

bool dt_paste(uint32_t pid, const void *identity, uint32_t sequence, bool shift, bool insert) {
    @autoreleasepool {
        CGKeyCode key = insert ? kVK_Help : kVK_ANSI_V;
        CGEventFlags flags = insert ? 0 : kCGEventFlagMaskCommand;
        if (shift) flags |= kCGEventFlagMaskShift;
        CGEventSourceRef source = CGEventSourceCreate(kCGEventSourceStatePrivate);
        CGEventRef down = CGEventCreateKeyboardEvent(source, key, true);
        CGEventRef up = CGEventCreateKeyboardEvent(source, key, false);
        bool sent = down && up && dt_trusted() && !dt_modifiers_held() &&
            (uint32_t)NSPasteboard.generalPasteboard.changeCount == sequence &&
            dt_foreground(pid, identity);
        if (sent) {
            CGEventSetFlags(down, flags);
            CGEventSetFlags(up, flags);
            CGEventPostToPid((pid_t)pid, down);
            CGEventPostToPid((pid_t)pid, up);
        }
        if (down) CFRelease(down);
        if (up) CFRelease(up);
        if (source) CFRelease(source);
        return sent;
    }
}

// The handle may originate outside GPUI. Compare addresses, never dereference
// a caller-supplied pointer. The weak table also guards against window ID reuse.
static NSMapTable<NSNumber *, NSWindow *> *windows;
static NSUInteger nextWindow;

static BOOL containsView(NSView *view, const void *address) {
    if ((__bridge const void *)view == address) return YES;
    for (NSView *child in view.subviews) {
        if (containsView(child, address)) return YES;
    }
    return NO;
}

uintptr_t dt_window(const void *address) {
    if (!NSThread.isMainThread) return 0;
    if (!windows) windows = [NSMapTable strongToWeakObjectsMapTable];
    for (NSWindow *window in NSApp.windows) {
        if (!containsView(window.contentView, address)) continue;
        for (NSNumber *key in windows) {
            if ([windows objectForKey:key] == window) return key.unsignedIntegerValue;
        }
        [windows setObject:window forKey:@(++nextWindow)];
        return nextWindow;
    }
    return 0;
}

typedef struct {
    double x, y, width, height;
} DTFrame;

typedef struct {
    DTFrame frame, work;
    double mouseX, mouseY, scale;
} DTGeometry;

// AppKit uses points with positive Y up. Return top-left point coordinates;
// the resize gesture alone needs the screen's backing scale.
static DTFrame frame(NSRect rect) {
    return (DTFrame){ NSMinX(rect), -NSMaxY(rect), NSWidth(rect), NSHeight(rect) };
}

bool dt_geometry(uintptr_t token, bool pointer, DTGeometry *out) {
    __block bool valid = false;
    onMain(^{
        NSWindow *window = [windows objectForKey:@(token)];
        if (token && !window) return;
        NSPoint point = NSEvent.mouseLocation;
        NSScreen *screen = window.screen;
        if (pointer || !screen) {
            for (NSScreen *candidate in NSScreen.screens) {
                if (NSPointInRect(point, candidate.frame)) {
                    screen = candidate;
                    break;
                }
            }
        }
        if (!screen) screen = NSScreen.mainScreen;
        if (!screen) return;
        *out = (DTGeometry){frame(window ? window.frame : NSZeroRect), frame(screen.visibleFrame),
                            point.x, -point.y, screen.backingScaleFactor};
        valid = true;
    });
    return valid;
}

typedef enum {
    DTResize, DTPresent, DTPin, DTHud, DTHide, DTVisible, DTFocused, DTOpacity, DTTheme
} DTAction;

bool dt_window_action(uintptr_t token, DTAction action, DTFrame bounds, uint8_t value) {
    __block bool ok = false;
    onMain(^{
        NSWindow *w = [windows objectForKey:@(token)];
        if (!w) return;
        ok = true;
        switch (action) {
            case DTVisible: ok = w.visible; return;
            case DTFocused: ok = w.keyWindow; return;
            case DTHide: [w orderOut:nil]; return;
            case DTOpacity: w.alphaValue = value / 255.; return;
            case DTTheme:
                w.appearance = [NSAppearance appearanceNamed:value ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
                return;
            default: break;
        }
        NSRect rect = NSMakeRect(bounds.x, -bounds.y - bounds.height, bounds.width, bounds.height);
        [w setFrame:rect display:YES animate:NO];
        if (action == DTResize) return;
        // GPUI's nonactivating panel can be key while another app is active.
        // Blur handling belongs to the view, which protects unsaved drafts.
        w.hidesOnDeactivate = NO;
        w.level = NSFloatingWindowLevel;
        if (action == DTHud) {
            w.ignoresMouseEvents = YES;
            [w orderFrontRegardless];
        } else if (action == DTPin) {
            w.ignoresMouseEvents = NO;
            [w orderFrontRegardless];
        } else {
            if (![NSRunningApplication.currentApplication activateWithOptions:0])
                [NSApp activateIgnoringOtherApps:YES];
            [w makeKeyAndOrderFront:nil];
        }
    });
    return ok;
}

int dt_save_image(uintptr_t token, char *path, size_t capacity) {
    __block int result = 0;
    onMain(^{
        if (![windows objectForKey:@(token)]) return;
        NSSavePanel *panel = NSSavePanel.savePanel;
        if (!panel) { result = -1; return; }
        panel.nameFieldStringValue = @"DittoRs.png";
        panel.allowedContentTypes = @[UTTypePNG, UTTypeWebP];
        if ([panel runModal] == NSModalResponseOK) {
            result = [panel.URL getFileSystemRepresentation:path maxLength:capacity] ? 1 : -1;
        }
    });
    return result;
}
