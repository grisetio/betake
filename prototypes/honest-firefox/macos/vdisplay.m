#import <AppKit/AppKit.h>
#import <CoreGraphics/CoreGraphics.h>
#include <signal.h>

@interface CGVirtualDisplayDescriptor : NSObject
@property(retain, nonatomic) dispatch_queue_t queue;
@property(retain, nonatomic) NSString *name;
@property(nonatomic) unsigned int maxPixelsHigh;
@property(nonatomic) unsigned int maxPixelsWide;
@property(nonatomic) CGSize sizeInMillimeters;
@property(nonatomic) unsigned int serialNum;
@property(nonatomic) unsigned int productID;
@property(nonatomic) unsigned int vendorID;
@property(copy, nonatomic) void (^terminationHandler)(id, id);
@end

@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(unsigned int)width height:(unsigned int)height refreshRate:(double)refreshRate;
@end

@interface CGVirtualDisplaySettings : NSObject
@property(retain, nonatomic) NSArray *modes;
@property(nonatomic) unsigned int hiDPI;
@end

@interface CGVirtualDisplay : NSObject
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)descriptor;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)settings;
@property(readonly, nonatomic) unsigned int displayID;
@end

static NSMutableArray<NSNumber *> *watched;

static void killWatched(void) {
  for (NSNumber *pid in watched) {
    kill(pid.intValue, SIGKILL);
  }
  for (int attempt = 0; attempt < 50; attempt++) {
    BOOL alive = NO;
    for (NSNumber *pid in watched) {
      alive |= kill(pid.intValue, 0) == 0;
    }
    if (!alive) {
      return;
    }
    usleep(100000);
  }
}

static void emitState(CGDirectDisplayID own) {
  uint32_t count = 0;
  CGDirectDisplayID displays[16];
  CGGetOnlineDisplayList(16, displays, &count);
  printf("{\"display\": %u, \"main\": %u, \"online\": [", own, CGMainDisplayID());
  for (uint32_t i = 0; i < count; i++) {
    CGRect bounds = CGDisplayBounds(displays[i]);
    printf("%s{\"id\": %u, \"bounds\": [%.0f, %.0f, %.0f, %.0f], \"mirrorOf\": %u}", i ? ", " : "",
           displays[i], bounds.origin.x, bounds.origin.y, bounds.size.width, bounds.size.height,
           CGDisplayMirrorsDisplay(displays[i]));
  }
  printf("]}\n");
  fflush(stdout);
}

int main(int argc, const char *argv[]) {
  @autoreleasepool {
    if (argc != 3) {
      fprintf(stderr, "usage: vdisplay WIDTH HEIGHT\n");
      return 2;
    }
    unsigned int width = (unsigned int)atoi(argv[1]);
    unsigned int height = (unsigned int)atoi(argv[2]);
    watched = [NSMutableArray array];
    signal(SIGTERM, SIG_IGN);
    signal(SIGINT, SIG_IGN);
    signal(SIGHUP, SIG_IGN);

    CGVirtualDisplayDescriptor *descriptor = [CGVirtualDisplayDescriptor new];
    descriptor.queue = dispatch_get_main_queue();
    descriptor.name = @"live-web E5";
    descriptor.maxPixelsWide = width;
    descriptor.maxPixelsHigh = height;
    descriptor.sizeInMillimeters = CGSizeMake(width * 0.25, height * 0.25);
    descriptor.serialNum = 0xE5;
    descriptor.productID = 0xE5E5;
    descriptor.vendorID = 0xE5E5;
    descriptor.terminationHandler = ^(id a, id b) {};
    CGVirtualDisplay *display = [[CGVirtualDisplay alloc] initWithDescriptor:descriptor];
    if (!display || display.displayID == 0) {
      printf("{\"error\": \"virtual display refused\"}\n");
      return 1;
    }
    CGVirtualDisplaySettings *settings = [CGVirtualDisplaySettings new];
    settings.hiDPI = 0;
    settings.modes = @[ [[CGVirtualDisplayMode alloc] initWithWidth:width height:height refreshRate:60] ];
    if (![display applySettings:settings]) {
      printf("{\"error\": \"settings refused\"}\n");
      return 1;
    }
    [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:1.0]];
    emitState(display.displayID);

    dispatch_async(dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
      char line[256];
      while (fgets(line, sizeof line, stdin)) {
        int pid = 0;
        if (sscanf(line, "watch %d", &pid) == 1) {
          dispatch_sync(dispatch_get_main_queue(), ^{ [watched addObject:@(pid)]; });
        } else if (strncmp(line, "state", 5) == 0) {
          dispatch_sync(dispatch_get_main_queue(), ^{ emitState(display.displayID); });
        } else if (strncmp(line, "quit", 4) == 0) {
          break;
        }
      }
      dispatch_sync(dispatch_get_main_queue(), ^{
        killWatched();
        exit(0);
      });
    });
    [[NSRunLoop mainRunLoop] run];
  }
  return 0;
}
