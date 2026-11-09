#include <Carbon/Carbon.h>

static UInt32 option_held(void) { return optionKey; }

__attribute__((used, section("__DATA,__interpose"))) static const struct {
  const void *replacement;
  const void *replacee;
} interposers[] = {{(const void *)option_held, (const void *)GetCurrentEventKeyModifiers}};
