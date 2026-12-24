#import <Cocoa/Cocoa.h>
#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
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

// NSWorkspace and NSRunningApplication support queries from the clipboard worker.
uint32_t dt_front(char *name, size_t capacity, double *launch) {
    @autoreleasepool {
        NSRunningApplication *app = NSWorkspace.sharedWorkspace.frontmostApplication;
        if (app.processIdentifier <= 0) return 0;
        *launch = app.launchDate.timeIntervalSinceReferenceDate;
        NSString *source = app.bundleIdentifier ?: app.executableURL.lastPathComponent ?: app.localizedName;
        if (![source getCString:name maxLength:capacity encoding:NSUTF8StringEncoding]) name[0] = 0;
        return (uint32_t)app.processIdentifier;
    }
}

static bool matches(NSRunningApplication *app, uint32_t pid, double launch) {
    return pid && pid != (uint32_t)getpid() && (uint32_t)app.processIdentifier == pid &&
        !app.terminated && launch != 0 && app.launchDate.timeIntervalSinceReferenceDate == launch;
}

bool dt_foreground(uint32_t pid, double launch) {
    @autoreleasepool {
        return matches(NSWorkspace.sharedWorkspace.frontmostApplication, pid, launch);
    }
}

bool dt_activate(uint32_t pid, double launch) {
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:(pid_t)pid];
        if (!matches(app, pid, launch)) return false;
        NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
        if (matches(front, pid, launch)) return true;
        if (front && front.processIdentifier != getpid()) return false;
        return [app activateWithOptions:0];
    }
}

bool dt_modifiers_held(void) {
    CGEventFlags flags = CGEventSourceFlagsState(kCGEventSourceStateCombinedSessionState);
    return (flags & (kCGEventFlagMaskShift | kCGEventFlagMaskControl |
                     kCGEventFlagMaskAlternate | kCGEventFlagMaskCommand)) != 0;
}

bool dt_paste(uint32_t pid, double launch, uint32_t sequence, bool shift, bool insert) {
    @autoreleasepool {
        CGKeyCode key = insert ? kVK_Help : kVK_ANSI_V;
        CGEventFlags flags = insert ? 0 : kCGEventFlagMaskCommand;
        if (shift) flags |= kCGEventFlagMaskShift;
        CGEventRef down = CGEventCreateKeyboardEvent(NULL, key, true);
        CGEventRef up = CGEventCreateKeyboardEvent(NULL, key, false);
        bool sent = down && up && dt_trusted() && !dt_modifiers_held() &&
            (uint32_t)NSPasteboard.generalPasteboard.changeCount == sequence &&
            dt_foreground(pid, launch);
        if (sent) {
            CGEventSetFlags(down, flags);
            CGEventSetFlags(up, flags);
            CGEventPostToPid((pid_t)pid, down);
            CGEventPostToPid((pid_t)pid, up);
        }
        if (down) CFRelease(down);
        if (up) CFRelease(up);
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
        } else {
            if (@available(macOS 14, *)) [NSApp activate];
            else [NSApp activateIgnoringOtherApps:YES];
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
        panel.allowedFileTypes = @[@"png", @"webp"];
        if ([panel runModal] == NSModalResponseOK) {
            result = [panel.URL getFileSystemRepresentation:path maxLength:capacity] ? 1 : -1;
        }
    });
    return result;
}
