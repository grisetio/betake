#import <Foundation/Foundation.h>
#include <dispatch/dispatch.h>
#include <errno.h>
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/thread_policy.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/event.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern char **environ;

enum { PRIO_DARWIN_ROLE_PRIVATE = 6 };

static volatile sig_atomic_t held_child;

static void forward_signal(int signum) {
  if (held_child > 0) kill(held_child, signum);
}

static mach_timebase_info_data_t timebase;
static int wait_count = 200;
static uint64_t wait_ns = 8333333;

static double ms_since(uint64_t start) {
  return (double)(mach_absolute_time() - start) * timebase.numer / timebase.denom / 1e6;
}

static uint64_t ticks_from_ns(uint64_t ns) {
  return ns * timebase.denom / timebase.numer;
}

typedef void (*wait_fn)(double *out);

static void wait_kqueue(double *out, uint32_t extra) {
  int kq = kqueue();
  struct kevent change, event;
  for (int i = 0; i < wait_count; i++) {
    EV_SET(&change, 1, EVFILT_TIMER, EV_ADD | EV_ONESHOT, NOTE_USECONDS | extra,
           (intptr_t)(wait_ns / 1000), NULL);
    uint64_t start = mach_absolute_time();
    kevent(kq, &change, 1, &event, 1, NULL);
    out[i] = ms_since(start);
  }
  close(kq);
}

static void wait_kqueue_plain(double *out) { wait_kqueue(out, 0); }
static void wait_kqueue_critical(double *out) { wait_kqueue(out, NOTE_CRITICAL); }

static void wait_dispatch(double *out, unsigned long flags) {
  dispatch_queue_t queue = dispatch_queue_create("e17.probe", DISPATCH_QUEUE_SERIAL);
  dispatch_semaphore_t done = dispatch_semaphore_create(0);
  for (int i = 0; i < wait_count; i++) {
    dispatch_source_t timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, flags, queue);
    dispatch_source_set_event_handler(timer, ^{ dispatch_semaphore_signal(done); });
    uint64_t start = mach_absolute_time();
    dispatch_source_set_timer(timer, dispatch_time(DISPATCH_TIME_NOW, (int64_t)wait_ns),
                              DISPATCH_TIME_FOREVER, 0);
    dispatch_resume(timer);
    dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
    out[i] = ms_since(start);
    dispatch_source_cancel(timer);
  }
}

static void wait_dispatch_plain(double *out) { wait_dispatch(out, 0); }
static void wait_dispatch_strict(double *out) { wait_dispatch(out, DISPATCH_TIMER_STRICT); }

static void wait_nanosleep(double *out) {
  struct timespec delay = {0, (long)wait_ns};
  for (int i = 0; i < wait_count; i++) {
    uint64_t start = mach_absolute_time();
    nanosleep(&delay, NULL);
    out[i] = ms_since(start);
  }
}

static void wait_condvar(double *out) {
  pthread_mutex_t mutex = PTHREAD_MUTEX_INITIALIZER;
  pthread_cond_t cond = PTHREAD_COND_INITIALIZER;
  struct timespec delay = {0, (long)wait_ns};
  pthread_mutex_lock(&mutex);
  for (int i = 0; i < wait_count; i++) {
    uint64_t start = mach_absolute_time();
    pthread_cond_timedwait_relative_np(&cond, &mutex, &delay);
    out[i] = ms_since(start);
  }
  pthread_mutex_unlock(&mutex);
}

static void wait_runloop(double *out) {
  CFRunLoopTimerRef keepalive = CFRunLoopTimerCreate(NULL, CFAbsoluteTimeGetCurrent() + 1e9, 0, 0, 0, NULL, NULL);
  CFRunLoopAddTimer(CFRunLoopGetCurrent(), keepalive, kCFRunLoopDefaultMode);
  for (int i = 0; i < wait_count; i++) {
    uint64_t start = mach_absolute_time();
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, (double)wait_ns / 1e9, false);
    out[i] = ms_since(start);
  }
  CFRunLoopRemoveTimer(CFRunLoopGetCurrent(), keepalive, kCFRunLoopDefaultMode);
  CFRelease(keepalive);
}

static void wait_realtime(double *out) {
  thread_time_constraint_policy_data_t policy = {
      (uint32_t)ticks_from_ns(wait_ns), (uint32_t)ticks_from_ns(1000000),
      (uint32_t)ticks_from_ns(2000000), 1};
  thread_policy_set(mach_thread_self(), THREAD_TIME_CONSTRAINT_POLICY,
                    (thread_policy_t)&policy, THREAD_TIME_CONSTRAINT_POLICY_COUNT);
  for (int i = 0; i < wait_count; i++) {
    uint64_t start = mach_absolute_time();
    mach_wait_until(start + ticks_from_ns(wait_ns));
    out[i] = ms_since(start);
  }
}

static const struct {
  const char *name;
  wait_fn fn;
} methods[] = {
    {"kqueue", wait_kqueue_plain},
    {"kqueue-critical", wait_kqueue_critical},
    {"dispatch", wait_dispatch_plain},
    {"dispatch-strict", wait_dispatch_strict},
    {"nanosleep", wait_nanosleep},
    {"condvar", wait_condvar},
    {"runloop", wait_runloop},
    {"realtime", wait_realtime},
};

static int compare(const void *a, const void *b) {
  double x = *(const double *)a, y = *(const double *)b;
  return (x > y) - (x < y);
}

static double quantile(const double *sorted, int n, double q) {
  double pos = q * (n - 1);
  int low = (int)pos;
  int high = low + 1 < n ? low + 1 : low;
  return sorted[low] + (sorted[high] - sorted[low]) * (pos - low);
}

static const char *qos_name(qos_class_t qos) {
  switch (qos) {
    case QOS_CLASS_USER_INTERACTIVE: return "user-interactive";
    case QOS_CLASS_USER_INITIATED: return "user-initiated";
    case QOS_CLASS_DEFAULT: return "default";
    case QOS_CLASS_UTILITY: return "utility";
    case QOS_CLASS_BACKGROUND: return "background";
    default: return "unspecified";
  }
}

static qos_class_t qos_from(const char *name) {
  if (!strcmp(name, "user-interactive")) return QOS_CLASS_USER_INTERACTIVE;
  if (!strcmp(name, "user-initiated")) return QOS_CLASS_USER_INITIATED;
  if (!strcmp(name, "default")) return QOS_CLASS_DEFAULT;
  if (!strcmp(name, "utility")) return QOS_CLASS_UTILITY;
  return QOS_CLASS_UNSPECIFIED;
}

struct probe_args {
  const char *method;
  qos_class_t qos;
};

static void print_policy(void) {
  struct task_category_policy category = {0};
  struct task_qos_policy latency = {0}, throughput = {0};
  mach_msg_type_number_t count = TASK_CATEGORY_POLICY_COUNT;
  boolean_t get_default = FALSE;
  kern_return_t category_kr = task_policy_get(mach_task_self(), TASK_CATEGORY_POLICY,
                                              (task_policy_t)&category, &count, &get_default);
  count = TASK_QOS_POLICY_COUNT;
  get_default = FALSE;
  kern_return_t latency_kr = task_policy_get(mach_task_self(), TASK_BASE_LATENCY_QOS_POLICY,
                                             (task_policy_t)&latency, &count, &get_default);
  count = TASK_QOS_POLICY_COUNT;
  get_default = FALSE;
  kern_return_t throughput_kr = task_policy_get(mach_task_self(), TASK_BASE_THROUGHPUT_QOS_POLICY,
                                                (task_policy_t)&throughput, &count, &get_default);
  errno = 0;
  int role = getpriority(PRIO_DARWIN_ROLE_PRIVATE, 0);
  int role_errno = errno;
  errno = 0;
  int darwin_bg = getpriority(PRIO_DARWIN_PROCESS, 0);
  printf("\"policy\":{\"pid\":%d,\"ppid\":%d,\"task_role\":%d,\"task_role_kr\":%d,"
         "\"latency_tier\":%d,\"latency_kr\":%d,\"throughput_tier\":%d,\"throughput_kr\":%d,"
         "\"darwin_role\":%d,\"darwin_role_errno\":%d,\"darwin_bg\":%d,\"main_qos\":\"%s\"}",
         getpid(), getppid(), category.role, category_kr,
         latency.task_latency_qos_tier, latency_kr, throughput.task_throughput_qos_tier,
         throughput_kr, role, role_errno, darwin_bg, qos_name(qos_class_self()));
}

static void *run_methods(void *raw) {
  struct probe_args *args = raw;
  if (args->qos != QOS_CLASS_UNSPECIFIED) pthread_set_qos_class_self_np(args->qos, 0);
  double *samples = calloc((size_t)wait_count, sizeof(double));
  int first = 1;
  printf("\"thread_qos\":\"%s\",\"waits\":{", qos_name(qos_class_self()));
  for (size_t m = 0; m < sizeof methods / sizeof methods[0]; m++) {
    if (strcmp(args->method, "all") && strcmp(args->method, methods[m].name)) continue;
    methods[m].fn(samples);
    qsort(samples, (size_t)wait_count, sizeof(double), compare);
    printf("%s\"%s\":{\"count\":%d,\"median\":%.3f,\"p95\":%.3f,\"max\":%.3f,\"min\":%.3f}",
           first ? "" : ",", methods[m].name, wait_count, quantile(samples, wait_count, 0.5),
           quantile(samples, wait_count, 0.95), samples[wait_count - 1], samples[0]);
    fflush(stdout);
    first = 0;
  }
  printf("}");
  free(samples);
  return NULL;
}

static id begin_activity(void) {
  return [[NSProcessInfo processInfo]
      beginActivityWithOptions:NSActivityUserInitiated | NSActivityLatencyCritical
                        reason:@"live-web E17 timer probe"];
}

static void usage(void) {
  fprintf(stderr,
          "usage: timerprobe probe [--method NAME|all] [--count N] [--wait-us N]\n"
          "                        [--qos NAME] [--latency-tier N] [--role N] [--activity]\n"
          "       timerprobe hold [--latency-tier N] [--role N] -- PROGRAM [ARG...]\n");
  exit(2);
}

static int set_latency_tier(int tier) {
  struct task_qos_policy policy = {LATENCY_QOS_TIER_0 + (uint32_t)tier, THROUGHPUT_QOS_TIER_0};
  return task_policy_set(mach_task_self(), TASK_BASE_LATENCY_QOS_POLICY,
                         (task_policy_t)&policy, TASK_QOS_POLICY_COUNT);
}

int main(int argc, char **argv) {
  @autoreleasepool {
    mach_timebase_info(&timebase);
    if (argc < 2) usage();
    const char *mode = argv[1];
    struct probe_args args = {"all", QOS_CLASS_UNSPECIFIED};
    int latency_tier = -1, role = -1, activity = 0, child = 0;
    for (int i = 2; i < argc; i++) {
      if (!strcmp(argv[i], "--")) { child = i + 1; break; }
      else if (!strcmp(argv[i], "--method") && i + 1 < argc) args.method = argv[++i];
      else if (!strcmp(argv[i], "--count") && i + 1 < argc) wait_count = atoi(argv[++i]);
      else if (!strcmp(argv[i], "--wait-us") && i + 1 < argc) wait_ns = strtoull(argv[++i], NULL, 10) * 1000;
      else if (!strcmp(argv[i], "--qos") && i + 1 < argc) args.qos = qos_from(argv[++i]);
      else if (!strcmp(argv[i], "--latency-tier") && i + 1 < argc) latency_tier = atoi(argv[++i]);
      else if (!strcmp(argv[i], "--role") && i + 1 < argc) role = atoi(argv[++i]);
      else if (!strcmp(argv[i], "--activity")) activity = 1;
      else usage();
    }
    if (wait_count < 1) usage();
    int latency_kr = latency_tier >= 0 ? set_latency_tier(latency_tier) : 0;
    int role_rc = role >= 0 ? setpriority(PRIO_DARWIN_ROLE_PRIVATE, 0, role) : 0;
    if (!strcmp(mode, "hold")) {
      if (!child || child >= argc) usage();
      id token = begin_activity();
      pid_t pid;
      int rc = posix_spawnp(&pid, argv[child], NULL, NULL, &argv[child], environ);
      if (rc) { fprintf(stderr, "spawn: %s\n", strerror(rc)); return 127; }
      held_child = pid;
      struct sigaction forward = {.sa_handler = forward_signal};
      sigaction(SIGTERM, &forward, NULL);
      sigaction(SIGINT, &forward, NULL);
      sigaction(SIGHUP, &forward, NULL);
      int status = 0;
      while (waitpid(pid, &status, 0) < 0) {}
      [[NSProcessInfo processInfo] endActivity:token];
      return WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
    }
    if (strcmp(mode, "probe")) usage();
    id token = activity ? begin_activity() : nil;
    printf("{\"wait_ms\":%.3f,\"latency_set_kr\":%d,\"role_set_rc\":%d,\"activity\":%s,",
           (double)wait_ns / 1e6, latency_kr, role_rc, activity ? "true" : "false");
    print_policy();
    printf(",");
    pthread_t thread;
    pthread_create(&thread, NULL, run_methods, &args);
    pthread_join(thread, NULL);
    printf("}\n");
    if (token) [[NSProcessInfo processInfo] endActivity:token];
  }
  return 0;
}
