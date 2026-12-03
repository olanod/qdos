// Throwaway test init: what does the i6300esb watchdog do under QEMU at each ending?
#define _GNU_SOURCE
#include <fcntl.h>
#include <linux/watchdog.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static double t0;
static void say(const char *what) { printf("EXP %6.2f %s\n", now() - t0, what); fflush(stdout); }
static void tick(int seconds, const char *what) {
    for (int i = 1; i <= seconds; i++) { sleep(1); char b[96]; snprintf(b, sizeof b, "%s +%d s", what, i); say(b); }
}
static int open_wdt(int timeout) {
    int fd = open("/dev/watchdog", O_WRONLY | O_CLOEXEC);
    if (fd < 0) { perror("EXP open /dev/watchdog"); return -1; }
    struct watchdog_info info = {0};
    ioctl(fd, WDIOC_GETSUPPORT, &info);
    int t = 0; ioctl(fd, WDIOC_GETTIMEOUT, &t);
    int boot = -1; int br = ioctl(fd, WDIOC_GETBOOTSTATUS, &boot); printf("EXP bootstatus -> %d %#x%s\n", br, boot, boot & WDIOF_CARDRESET ? " (CARDRESET)" : "");
    printf("EXP identity=%s options=%#x default_timeout=%d\n", info.identity, info.options, t);
    if (timeout) { t = timeout; int r = ioctl(fd, WDIOC_SETTIMEOUT, &t); printf("EXP settimeout(%d) -> %d granted=%d\n", timeout, r, t); }
    fflush(stdout);
    return fd;
}
int main(void) {
    t0 = now();
    mkdir("/dev", 0755); mkdir("/proc", 0755); mkdir("/sys", 0755);
    mount("devtmpfs", "/dev", "devtmpfs", 0, 0); mount("proc", "/proc", "proc", 0, 0); mount("sysfs", "/sys", "sysfs", 0, 0);
    int con = open("/dev/console", O_RDWR); dup2(con, 0); dup2(con, 1); dup2(con, 2);
    char cmd[2048] = {0}; int c = open("/proc/cmdline", O_RDONLY); read(c, cmd, sizeof cmd - 1); close(c);
    char *e = strstr(cmd, "exp="); char mode[32] = "none"; if (e) sscanf(e + 4, "%31s", mode);
    printf("EXP mode=%s\n", mode);
    printf("EXP /dev/watchdog before the module: %s\n", access("/dev/watchdog", F_OK) ? "absent" : "present");
    int m = open("/i6300esb.ko", O_RDONLY); long r = syscall(SYS_finit_module, m, "", 0); close(m);
    printf("EXP finit_module -> %ld\n", r); if (r) perror("EXP finit_module");
    for (int i = 0; i < 50 && access("/dev/watchdog", F_OK); i++) usleep(100000);
    printf("EXP /dev/watchdog after the module: %s\n", access("/dev/watchdog", F_OK) ? "absent" : "present");
    fflush(stdout);
    if (!strcmp(mode, "max")) {
        int fd = open_wdt(0);
        for (int t = 1; t <= 4096; t *= 2) { int g = t; int rr = ioctl(fd, WDIOC_SETTIMEOUT, &g); printf("EXP settimeout(%d) -> %d granted=%d\n", t, rr, g); }
        write(fd, "V", 1); close(fd); say("disarmed"); reboot(RB_POWER_OFF);
    }
    int fd = open_wdt(10);
    if (!strcmp(mode, "nofeed")) { tick(40, "open, never fed"); }
    else if (!strcmp(mode, "feed")) { for (int i = 1; i <= 12; i++) { sleep(2); write(fd, "\0", 1); } say("fed for 24 s: survived"); write(fd, "V", 1); close(fd); reboot(RB_POWER_OFF); }
    else if (!strcmp(mode, "close")) { close(fd); tick(40, "closed without the magic"); }
    else if (!strcmp(mode, "magic")) { write(fd, "V", 1); close(fd); tick(25, "closed with the magic"); say("survived"); reboot(RB_POWER_OFF); }
    else if (!strcmp(mode, "reopen")) { close(fd); sleep(3); fd = open_wdt(0); write(fd, "V", 1); close(fd); tick(25, "reopened, magic, closed"); say("survived"); reboot(RB_POWER_OFF); }
    else if (!strcmp(mode, "panic")) { sleep(2); write(fd, "\0", 1); say("fed once; panicking"); int s = open("/proc/sysrq-trigger", O_WRONLY); write(s, "c", 1); tick(40, "after sysrq-c?"); }
    else if (!strcmp(mode, "halt")) { close(fd); say("closed without the magic; halting"); sync(); reboot(RB_HALT_SYSTEM); }
    else if (!strcmp(mode, "halt-disarm")) { close(fd); fd = open_wdt(0); write(fd, "V", 1); close(fd); say("disarmed; halting"); sync(); reboot(RB_HALT_SYSTEM); }
    else if (!strcmp(mode, "killed")) {
        // A child holds the device, as the system process would, and is killed.
        pid_t p = fork();
        if (!p) { for (;;) { sleep(1); write(fd, "\0", 1); } }
        close(fd); sleep(5); say("killing the feeder"); syscall(SYS_kill, p, 9); tick(40, "feeder killed");
    }
    say("end of the mode: sleeping"); for (;;) sleep(60);
}
