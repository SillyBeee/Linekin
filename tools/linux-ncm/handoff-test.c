/* Linux-only policy regression tests. All fixture paths live under mkdtemp. */
#define UDEV_DB "db"
#define USB_SYS "usb"
#define ARRIVAL_SOCKET "arrival.sock"
#include "handoff.c"
#include <assert.h>
#include <sys/wait.h>

static void text(const char *path,const char *value)
{
    FILE *f=fopen(path,"w");
    assert(f && fputs(value,f)>=0 && !fclose(f));
}
int main(void)
{
    char tmp[]="/tmp/linekin-arrival-XXXXXX";
    assert(mkdtemp(tmp) && !chdir(tmp));
    assert(!mkdir("usb",0700) && !mkdir("usb/2-1:1.0",0700));
    assert(!mkdir("usb/2-1:1.0/net",0700) && !mkdir("usb/2-1:1.0/net/en1",0700));
    struct arrival event={.port="2-1",.bus=2,.address=9};
    const char *flags="usb/2-1:1.0/net/en1/flags";
    const char *index="usb/2-1:1.0/net/en1/ifindex";
    text(flags,"0x1002\n"); text(index,"28\n");
    assert(!arrival_idle(&event,1,0)); /* unknown publication state */
    assert(!mkdir("db",0700));
    assert(arrival_idle(&event,1,0));
    text(flags,"0x1003\n"); assert(!arrival_idle(&event,1,0)); /* administratively up */
    text(flags,"0x1002\n"); text("db/n28","");
    assert(!arrival_idle(&event,1,0)); /* already published, even if now down */
    assert(!valid_port("../../2-1"));
    int listener=arrival_listen(); assert(listener>=0);
    setenv("DEVPATH","/devices/pci/usb2/2-1",1);
    setenv("ACTION","add",1); setenv("SUBSYSTEM","usb",1); setenv("DEVTYPE","usb_device",1);
    setenv("BUSNUM","002",1); setenv("DEVNUM","009",1); setenv("SYNTH_UUID","0",1);
    assert(!arrival_notify() && arrival_accept(listener,&event)<0);
    unsetenv("SYNTH_UUID");
    if (!geteuid()) {
        pid_t child=fork(); assert(child>=0);
        if (!child) _exit(arrival_notify());
        struct pollfd ready={.fd=listener,.events=POLLIN};
        assert(poll(&ready,1,1000)==1);
        int client=arrival_accept(listener,&event);
        assert(client>=0 && !strcmp(event.port,"2-1") && event.bus==2 && event.address==9);
        assert(arrival_current(client,&event));
        event.expires_ms=now_ms()-1; assert(!arrival_current(client,&event));
        close(client); int status; assert(waitpid(child,&status,0)==child && WIFEXITED(status) && !WEXITSTATUS(status));
    }
    int peers[2]; assert(!socketpair(AF_UNIX,SOCK_SEQPACKET,0,peers));
    event.expires_ms=now_ms()+100; close(peers[1]); assert(!arrival_current(peers[0],&event));
    close(peers[0]); close(listener);
    assert(!unlink(ARRIVAL_SOCKET) && !unlink(flags) && !unlink(index) && !unlink("db/n28"));
    assert(!rmdir("db") && !rmdir("usb/2-1:1.0/net/en1") && !rmdir("usb/2-1:1.0/net"));
    assert(!rmdir("usb/2-1:1.0") && !rmdir("usb") && !chdir("/") && !rmdir(tmp));
    puts("OK: unpublished/down native guard, synthetic add, notification deadline and live peer");
}
