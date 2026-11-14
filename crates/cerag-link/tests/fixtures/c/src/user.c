#include "shop/user.h"
#include <stdlib.h>
#include <string.h>

static int name_ok(const char *n) { return n && strlen(n) > 0; }  // @none

int user_valid(const struct user *u) {
    return name_ok(u->name);  // @link src/user.c#name_ok
}

struct user *user_new(const char *name) {
    struct user *u = malloc(sizeof *u);  // @link include/shop/user.h#user
    u->name = name;
    return u;
}
