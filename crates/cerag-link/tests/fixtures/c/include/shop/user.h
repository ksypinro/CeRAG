#ifndef SHOP_USER_H
#define SHOP_USER_H
struct user { const char *name; };
int user_valid(const struct user *u);
struct user *user_new(const char *name);
#endif
