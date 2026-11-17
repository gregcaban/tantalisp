#define _DEFAULT_SOURCE
#include <setjmp.h>
#include <stddef.h>

struct tl_frame {
    struct tl_frame *prev;
    jmp_buf buf;
};

static _Thread_local struct tl_frame *tl_top = NULL;

int tl_protected_call(void (*body)(void *), void *ctx) {
    struct tl_frame frame;
    frame.prev = tl_top;
    tl_top = &frame;
    if (_setjmp(frame.buf) != 0) {
        tl_top = frame.prev;
        return 1;
    }
    body(ctx);
    tl_top = frame.prev;
    return 0;
}

int tl_raise(void) {
    if (tl_top == NULL) {
        return 0;
    }
    _longjmp(tl_top->buf, 1);
}
