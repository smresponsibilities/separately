#import <Cocoa/Cocoa.h>

typedef struct {
    void *ctx;
    void (*add_header)(void *ctx, const char *label);
    void (*add_separator)(void *ctx);
    void (*add_action)(void *ctx, const char *label, int enabled, int action_index);
} SeparatelyMenuBuilder;

typedef void (*SeparatelyBuildMenuFn)(void *ctx, SeparatelyMenuBuilder builder);
typedef int (*SeparatelyActionFn)(void *ctx, int action_index);

static id gDelegate = nil;

@interface SeparatelyTrayDelegate : NSObject <NSMenuDelegate>
@property (nonatomic, assign) void *rustCtx;
@property (nonatomic, assign) SeparatelyBuildMenuFn buildMenu;
@property (nonatomic, assign) SeparatelyActionFn runAction;
@property (nonatomic, strong) NSMenu *menu;
@property (nonatomic, strong) NSStatusItem *statusItem;
@end

static void separately_add_header(void *ctx, const char *label) {
    NSMenu *menu = (__bridge NSMenu *)ctx;
    NSString *text = [NSString stringWithUTF8String:label];
    if (text == nil) {
        return;
    }
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:text action:nil keyEquivalent:@""];
    item.enabled = NO;
    [menu addItem:item];
}

static void separately_add_separator(void *ctx) {
    NSMenu *menu = (__bridge NSMenu *)ctx;
    [menu addItem:[NSMenuItem separatorItem]];
}

static void separately_add_action(void *ctx, const char *label, int enabled, int action_index) {
    NSMenu *menu = (__bridge NSMenu *)ctx;
    NSString *text = [NSString stringWithUTF8String:label];
    if (text == nil) {
        return;
    }
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:text
                                                  action:@selector(performTrayAction:)
                                           keyEquivalent:@""];
    item.target = gDelegate;
    item.tag = (NSInteger)action_index;
    item.enabled = enabled ? YES : NO;
    [menu addItem:item];
}

@implementation SeparatelyTrayDelegate

- (void)rebuildMenu:(NSMenu *)menu {
    [menu removeAllItems];
    if (self.buildMenu != NULL) {
        SeparatelyMenuBuilder builder;
        builder.ctx = (__bridge void *)menu;
        builder.add_header = separately_add_header;
        builder.add_separator = separately_add_separator;
        builder.add_action = separately_add_action;
        self.buildMenu(self.rustCtx, builder);
    }
    [menu addItem:[NSMenuItem separatorItem]];
    NSMenuItem *quit = [[NSMenuItem alloc] initWithTitle:@"Quit Separately"
                                                  action:@selector(quitTray:)
                                           keyEquivalent:@""];
    quit.target = self;
    [menu addItem:quit];
}

- (void)menuNeedsUpdate:(NSMenu *)menu {
    [self rebuildMenu:menu];
}

- (void)menuWillOpen:(NSMenu *)menu {
    [self rebuildMenu:menu];
}

- (void)performTrayAction:(id)sender {
    NSMenuItem *item = (NSMenuItem *)sender;
    if (self.runAction != NULL) {
        int shouldQuit = self.runAction(self.rustCtx, (int)item.tag);
        if (shouldQuit) {
            [NSApp terminate:nil];
        }
    }
}

- (void)quitTray:(id)sender {
    (void)sender;
    [NSApp terminate:nil];
}

@end

int separately_tray_macos_run(const char *title,
                              void *ctx,
                              SeparatelyBuildMenuFn build,
                              SeparatelyActionFn action) {
    (void)title;
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [app finishLaunching];

        SeparatelyTrayDelegate *delegate = [[SeparatelyTrayDelegate alloc] init];
        delegate.rustCtx = ctx;
        delegate.buildMenu = build;
        delegate.runAction = action;

        NSMenu *menu = [[NSMenu alloc] initWithTitle:@"Separately"];
        [menu setAutoenablesItems:NO];
        menu.delegate = delegate;
        delegate.menu = menu;

        NSStatusItem *item = [[NSStatusBar systemStatusBar] statusItemWithLength:NSSquareStatusItemLength];
        if (item == nil) {
            return 1;
        }
        delegate.statusItem = item;
        item.menu = menu;

        if (@available(macOS 11.0, *)) {
            NSImage *image = [NSImage imageWithSystemSymbolName:@"square.stack.3d.up"
                                       accessibilityDescription:@"Separately"];
            if (image != nil) {
                [image setTemplate:YES];
                item.button.image = image;
            } else {
                item.button.title = @"S";
            }
        } else {
            item.button.title = @"S";
        }

        gDelegate = delegate;
        [app run];
    }
    return 0;
}
