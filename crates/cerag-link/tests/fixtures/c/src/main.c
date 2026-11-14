#include "shop/user.h"
#include "util.h"

int main(void) {
    struct user *u = user_new("a");  // @link include/shop/user.h#user, include/shop/user.h#user_new
    if (!user_valid(u)) {  // @link include/shop/user.h#user_valid
        log_line("invalid");  // @link src/util.h#log_line
    }
    return 0;
}

static int twice(int x) { return x * 2; }  // @none

int compute(struct user *u) {  // @link include/shop/user.h#user
    int a = twice(1);  // @link src/main.c#twice
    log_line(u->name);  // @link src/util.h#log_line
    return a;
}
