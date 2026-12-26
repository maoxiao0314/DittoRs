#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>
#import <CoreGraphics/CoreGraphics.h>
#include <stdbool.h>

// Carbon registrations, AppKit objects and their callbacks belong to the main queue.
static void onMain(dispatch_block_t block) {
    if (NSThread.isMainThread) { @autoreleasepool { block(); } }
    else dispatch_sync(dispatch_get_main_queue(), ^{ @autoreleasepool { block(); } });
}

typedef struct { uint32_t code, modifiers; int64_t action; } DTKey;
typedef void (*DTDispatch)(int64_t);
static DTDispatch emit;
static EventHandlerRef handler;
static UInt32 serial;
static const OSType signature = 'DtRs';

@interface DTRegistration : NSObject
@property EventHotKeyRef token;
@property UInt32 serial;
@property int64_t action;
@end

@implementation DTRegistration
- (void)dealloc {
    if (_token) UnregisterEventHotKey(_token);
}
@end

static NSMutableDictionary<NSNumber *, DTRegistration *> *bindings;

static OSStatus pressed(EventHandlerCallRef next, EventRef event, void *context) {
    (void)next;
    (void)context;
    EventHotKeyID key;
    if (GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, NULL,
                          sizeof(key), NULL, &key) != noErr || key.signature != signature)
        return eventNotHandledErr;
    for (DTRegistration *binding in bindings.objectEnumerator) {
        if (binding.serial == key.id) {
            emit(binding.action);
            return noErr;
        }
    }
    return eventNotHandledErr;
}

static OSStatus grab(DTKey key, DTRegistration *registration) {
    EventHotKeyRef token = NULL;
    EventHotKeyID id = {signature, ++serial};
    OSStatus status = RegisterEventHotKey(key.code, key.modifiers, id, GetApplicationEventTarget(), 0, &token);
    if (status == noErr) {
        registration.token = token;
        registration.serial = id.id;
    }
    return status;
}

int32_t dt_probe(DTKey key) {
    __block OSStatus status = eventNotHandledErr;
    onMain(^{
        status = grab(key, [DTRegistration new]);
    });
    return status;
}

// Rust supplies a validated full keymap. Publish it in one main-queue turn.
// Retain old tokens until every new grab succeeds, including when two actions swap keys.
static OSStatus replace(const DTKey *keys, size_t count, size_t *failed) {
    if (!bindings) return eventNotHandledErr;
    NSMutableDictionary *next = [NSMutableDictionary dictionaryWithCapacity:count];
    for (size_t i = 0; i < count; ++i) {
        *failed = i;
        NSNumber *chord = @((keys[i].modifiers << 8) | keys[i].code);
        if (next[chord]) return eventHotKeyExistsErr;
        DTRegistration *binding = bindings[chord];
        if (!binding) {
            binding = [DTRegistration new];
            OSStatus error = grab(keys[i], binding);
            if (error != noErr) return error;
        }
        next[chord] = binding;
    }
    for (size_t i = 0; i < count; ++i) {
        NSNumber *chord = @((keys[i].modifiers << 8) | keys[i].code);
        ((DTRegistration *)next[chord]).action = keys[i].action;
    }
    bindings = next;
    return noErr;
}

int32_t dt_replace(const DTKey *keys, size_t count, size_t *failed) {
    __block OSStatus error;
    onMain(^{
        @autoreleasepool { error = replace(keys, count, failed); }
    });
    return error;
}

@interface DTMenu : NSObject
@property(nonatomic, strong) NSStatusItem *item;
@property(nonatomic, strong) NSMenu *menu;
@property(nonatomic) BOOL screenLocked;
@property(nonatomic) BOOL inactive;
@property(nonatomic) BOOL asleep;
@end

@implementation DTMenu
- (void)click:(NSStatusBarButton *)button {
    NSEvent *event = NSApp.currentEvent;
    if (event.type == NSEventTypeRightMouseUp || (event.modifierFlags & NSEventModifierFlagControl)) {
        [_menu popUpMenuPositioningItem:nil atLocation:NSMakePoint(0, NSMaxY(button.bounds)) inView:button];
    } else {
        emit(-10);
    }
}
- (void)performItem:(NSMenuItem *)sender { emit(sender.tag); }
// Sleep, screen lock and fast user switching can overlap. Clearing one
// condition must not resume monitoring while another is still active.
- (void)sessionChanged:(NSNotification *)notification {
    NSString *name = notification.name;
    if ([name isEqualToString:NSWorkspaceWillSleepNotification]) _asleep = YES;
    else if ([name isEqualToString:NSWorkspaceDidWakeNotification]) _asleep = NO;
    else if ([name isEqualToString:NSWorkspaceSessionDidResignActiveNotification]) _inactive = YES;
    else if ([name isEqualToString:NSWorkspaceSessionDidBecomeActiveNotification]) _inactive = NO;
    else if ([name isEqualToString:@"com.apple.screenIsLocked"]) _screenLocked = YES;
    else if ([name isEqualToString:@"com.apple.screenIsUnlocked"]) _screenLocked = NO;
    if (_asleep || _inactive || _screenLocked) {
        emit(-17);
        return;
    }
    // If the session query fails, wait for a later notification before resuming.
    CFDictionaryRef info = CGSessionCopyCurrentDictionary();
    if (!info) return;
    BOOL locked = CFDictionaryGetValue(info, CFSTR("CGSSessionScreenIsLocked")) == kCFBooleanTrue;
    CFRelease(info);
    if (!locked) emit(-18);
}
@end

static DTMenu *status;

int32_t dt_start(DTDispatch dispatch, bool tray) {
    __block OSStatus error;
    onMain(^{
        EventTypeSpec type = {kEventClassKeyboard, kEventHotKeyPressed};
        error = InstallEventHandler(GetApplicationEventTarget(), pressed, 1, &type, NULL, &handler);
        if (error != noErr) return;
        emit = dispatch;
        bindings = [NSMutableDictionary new];
        status = [DTMenu new];
        NSNotificationCenter *center = NSWorkspace.sharedWorkspace.notificationCenter;
        for (NSString *name in @[NSWorkspaceSessionDidResignActiveNotification,
                                 NSWorkspaceSessionDidBecomeActiveNotification,
                                 NSWorkspaceWillSleepNotification, NSWorkspaceDidWakeNotification])
            [center addObserver:status selector:@selector(sessionChanged:) name:name object:nil];
        for (NSString *name in @[@"com.apple.screenIsLocked", @"com.apple.screenIsUnlocked"])
            [NSDistributedNotificationCenter.defaultCenter addObserver:status
                selector:@selector(sessionChanged:) name:name object:nil];
        if (!tray) return;
        status.item = [NSStatusBar.systemStatusBar statusItemWithLength:NSVariableStatusItemLength];
        NSStatusBarButton *button = status.item.button;
        button.target = status;
        button.action = @selector(click:);
        [button sendActionOn:NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp];
        button.toolTip = @"DittoRs";
        button.image = [NSImage imageWithSystemSymbolName:@"doc.on.clipboard" accessibilityDescription:@"DittoRs"];
        if (!button.image) button.title = @"DittoRs";
    });
    return error;
}

void dt_titles(const char *const *titles, size_t count, bool paused) {
    onMain(^{
        if (!status) return;
        NSStatusBarButton *button = status.item.button;
        button.image = [NSImage imageWithSystemSymbolName:(paused ? @"pause.circle.fill" : @"doc.on.clipboard") accessibilityDescription:@"DittoRs"];
        button.title = button.image ? @"" : (paused ? @"DittoRs Ⅱ" : @"DittoRs");
        NSMenu *menu = [NSMenu new];
        for (size_t i = 0; i < count; ++i) {
            if (i == 2 || i == 6) [menu addItem:NSMenuItem.separatorItem];
            NSString *title = [NSString stringWithUTF8String:titles[i]];
            NSMenuItem *item = [menu addItemWithTitle:title action:@selector(performItem:) keyEquivalent:@""];
            item.target = status;
            item.tag = i == 6 ? -19 : -11 - (NSInteger)i; // -17 and -18 are session lock and unlock.
        }
        status.menu = menu;
    });
}

void dt_stop(void) {
    onMain(^{
        if (status) {
            [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:status];
            [NSDistributedNotificationCenter.defaultCenter removeObserver:status];
            if (status.item) [NSStatusBar.systemStatusBar removeStatusItem:status.item];
            status = nil;
        }
        bindings = nil;
        if (handler) RemoveEventHandler(handler);
        handler = NULL;
        emit = NULL;
    });
}

// The CLI has no NSApplication event loop. Dispatch Carbon hotkeys on its main thread.
void dt_pump(void) {
    @autoreleasepool {
        EventRef event = NULL;
        if (ReceiveNextEvent(0, NULL, 0, true, &event) == noErr) {
            SendEventToEventTarget(event, GetEventDispatcherTarget());
            ReleaseEvent(event);
        }
    }
}
