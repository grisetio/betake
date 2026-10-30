#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>

int main(void) {
  @autoreleasepool {
    CGEventRef probe = CGEventCreate(NULL);
    CGPoint cursor = CGEventGetLocation(probe);
    CFRelease(probe);
    NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
    uint32_t count = 0;
    CGDirectDisplayID displays[16];
    CGGetActiveDisplayList(16, displays, &count);
    printf("{\"postEventAccess\": %s, \"listenEventAccess\": %s, \"accessibilityTrusted\": %s, "
           "\"screenCaptureAccess\": %s, \"virtualDisplayClass\": %s, ",
           CGPreflightPostEventAccess() ? "true" : "false",
           CGPreflightListenEventAccess() ? "true" : "false",
           AXIsProcessTrusted() ? "true" : "false",
           CGPreflightScreenCaptureAccess() ? "true" : "false",
           NSClassFromString(@"CGVirtualDisplay") ? "true" : "false");
    printf("\"cursor\": [%.1f, %.1f], \"frontmostPid\": %d, \"frontmostBundle\": \"%s\", \"mainDisplay\": %u, \"displays\": [",
           cursor.x, cursor.y, front.processIdentifier, front.bundleIdentifier.UTF8String ?: "",
           CGMainDisplayID());
    for (uint32_t i = 0; i < count; i++) {
      CGRect bounds = CGDisplayBounds(displays[i]);
      printf("%s{\"id\": %u, \"bounds\": [%.0f, %.0f, %.0f, %.0f]}", i ? ", " : "", displays[i],
             bounds.origin.x, bounds.origin.y, bounds.size.width, bounds.size.height);
    }
    printf("]}\n");
  }
  return 0;
}
