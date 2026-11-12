#include <stdio.h>
#include <stdlib.h>
#include "buffer.h"

#define BUF_MAX 4096
#define MIN(a, b) ((a) < (b) ? (a) : (b))

/* A growable buffer. */
struct buffer {
    char *data;
    size_t len;
};

typedef struct buffer buffer_t;

enum mode { MODE_READ, MODE_WRITE };

static int counter = 0;

/* Creates a buffer. */
buffer_t *buffer_new(size_t cap) {
    buffer_t *b = malloc(sizeof(buffer_t));
    b->data = calloc(cap, 1);
    return b;
}

void buffer_free(buffer_t *b) {
    free(b->data);
    free(b);
}

int buffer_len(const buffer_t *b);
