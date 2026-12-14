/*
 * An independent host client of EDICT's C ABI (Addendum 01 ED-AT-34), built against include/edict_sdk.h alone.
 *
 * It reads a script, one operation per line, fields separated by tabs, runs each through the ABI, and prints one
 * line per operation: the operation, the status and the result (or error) text the library wrote, tab-separated.
 * tests/c_abi.rs runs the same script through EDICT's Rust API and compares the two outputs line by line.
 *
 * It holds a stack of handles: `create` and `restore` replace the current world, `branch` pushes a branch of it,
 * `close` releases the current handle and returns to the one below. Every buffer is freed as soon as it is
 * printed, a checkpoint after the restore that read it; the last line reports what the library still counts as
 * held (`leaks`), which must be nothing.
 *
 * Usage: abi_client <script>
 */
#define _CRT_SECURE_NO_WARNINGS /* fopen is standard C */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "edict_sdk.h"

#define MAX_HANDLES 8
#define MAX_FIELDS 4

static edict_world *handles[MAX_HANDLES];
static int depth = 0;

static edict_view view_of(const char *s) {
    edict_view v;
    v.data = (const uint8_t *)s;
    v.len = s ? strlen(s) : 0;
    return v;
}

static edict_buffer empty_buffer(void) {
    edict_buffer b;
    b.data = NULL;
    b.len = 0;
    return b;
}

/* Prints `op <TAB> status <TAB> buffer` and frees the buffer. */
static void report(const char *op, int32_t status, edict_buffer *b) {
    printf("%s\t%d\t", op, (int)status);
    if (b->data) {
        fwrite(b->data, 1, b->len, stdout);
    }
    printf("\n");
    edict_buffer_free(*b);
    *b = empty_buffer();
}

static edict_world *current(void) {
    return depth > 0 ? handles[depth - 1] : NULL;
}

/* A copy of a string the caller frees (strdup is not standard C). */
static char *copy_text(const char *s) {
    size_t n = strlen(s) + 1;
    char *c = (char *)malloc(n);
    memcpy(c, s, n);
    return c;
}

static char *read_file(const char *path) {
    FILE *f = fopen(path, "rb");
    if (!f) {
        return NULL;
    }
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    char *text = (char *)malloc((size_t)n + 1);
    if (fread(text, 1, (size_t)n, f) != (size_t)n) {
        fclose(f);
        free(text);
        return NULL;
    }
    text[n] = '\0';
    fclose(f);
    return text;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: abi_client <script>\n");
        return 2;
    }
    /* Unbuffered: what was printed before a failure is all there. */
    setvbuf(stdout, NULL, _IONBF, 0);
    char *script = read_file(argv[1]);
    if (!script) {
        fprintf(stderr, "cannot read %s\n", argv[1]);
        return 2;
    }
    char *config = NULL; /* the configuration of the current world, for a restore */
    char *line = script;
    while (line && *line) {
        char *next = strchr(line, '\n');
        if (next) {
            *next++ = '\0';
        }
        size_t len = strlen(line);
        if (len > 0 && line[len - 1] == '\r') {
            line[len - 1] = '\0';
        }
        if (*line == '\0') {
            line = next;
            continue;
        }
        char *f[MAX_FIELDS] = {NULL, NULL, NULL, NULL};
        int nf = 0;
        char *p = line;
        while (p && nf < MAX_FIELDS) {
            f[nf++] = p;
            p = strchr(p, '\t');
            if (p) {
                *p++ = '\0';
            }
        }
        const char *op = f[0];
        edict_buffer out = empty_buffer();
        int32_t st;
        if (strcmp(op, "abi_version") == 0) {
            printf("abi_version\t0\t%u\n", (unsigned)edict_abi_version());
        } else if (strcmp(op, "validate_content") == 0) {
            st = edict_validate_content(view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "create") == 0) {
            edict_world *w = NULL;
            st = edict_create(view_of(f[1]), &w, &out);
            report(op, st, &out);
            if (w) {
                handles[depth++] = w;
                free(config);
                config = copy_text(f[1]);
            }
        } else if (strcmp(op, "submit") == 0) {
            st = edict_submit(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "step") == 0) {
            st = edict_step(current(), &out);
            report(op, st, &out);
        } else if (strcmp(op, "advance") == 0) {
            st = edict_advance_to(current(), atoll(f[1]), atoll(f[2]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "query") == 0) {
            st = edict_query(current(), view_of(f[1]), view_of(f[2]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "events") == 0) {
            st = edict_read_events(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "tasks") == 0) {
            st = edict_read_pending_tasks(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "boundary") == 0) {
            st = edict_resolve_boundary(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "status") == 0) {
            st = edict_command_status(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "cancel") == 0) {
            st = edict_cancel_command(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "validate") == 0) {
            st = edict_validate_operation(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "describe") == 0) {
            st = edict_describe(current(), &out);
            report(op, st, &out);
        } else if (strcmp(op, "frontier") == 0) {
            st = edict_get_frontier(current(), &out);
            report(op, st, &out);
        } else if (strcmp(op, "hash") == 0) {
            st = edict_state_hash(current(), &out);
            report(op, st, &out);
        } else if (strcmp(op, "checkpoint") == 0) {
            st = edict_checkpoint(current(), &out);
            report(op, st, &out);
        } else if (strcmp(op, "windows") == 0) {
            st = edict_read_windows(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "pending_ops") == 0) {
            st = edict_read_pending_operations(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "enumerate") == 0) {
            st = edict_enumerate_operations(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "register") == 0) {
            st = edict_register_decision_provider(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "transfer") == 0) {
            st = edict_transfer_decision_authority(current(), view_of(f[1]), &out);
            report(op, st, &out);
        } else if (strcmp(op, "restore") == 0) {
            /* Checkpoint the current world, release it, and restore a new handle from the checkpoint. */
            edict_buffer cp = empty_buffer();
            st = edict_checkpoint(current(), &cp);
            if (st != EDICT_OK) {
                report(op, st, &cp);
            } else {
                edict_destroy(handles[--depth]);
                edict_view cpv;
                cpv.data = cp.data;
                cpv.len = cp.len;
                edict_world *w = NULL;
                st = edict_restore(view_of(config), cpv, &w, &out);
                edict_buffer_free(cp);
                report(op, st, &out);
                if (w) {
                    handles[depth++] = w;
                }
            }
        } else if (strcmp(op, "branch") == 0) {
            edict_world *b = NULL;
            st = edict_create_branch(current(), view_of(f[1]), &b, &out);
            report(op, st, &out);
            if (b) {
                handles[depth++] = b;
            }
        } else if (strcmp(op, "close") == 0) {
            if (depth == 0) {
                printf("close\t%d\t{\"code\":\"INVALID_SCHEMA\",\"details\":null,\"message\":\"no handle to close\",\"status\":\"error\"}\n", EDICT_INVALID_ARGUMENT);
            } else {
                st = edict_close(handles[--depth], &out);
                report(op, st, &out);
            }
        } else if (strcmp(op, "leaks") == 0) {
            printf("leaks\t0\t{\"buffers\":%lld,\"handles\":%lld}\n", (long long)edict_live_buffers(), (long long)edict_live_handles());
        } else {
            fprintf(stderr, "unknown operation %s\n", op);
            return 2;
        }
        line = next;
    }
    free(config);
    free(script);
    return 0;
}
