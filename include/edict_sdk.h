#ifndef EDICT_SDK_H
#define EDICT_SDK_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define EDICT_ABI_VERSION      1u
#define EDICT_OK               0
#define EDICT_INVALID_ARGUMENT 1
#define EDICT_INTERNAL_ERROR   99

typedef struct edict_world edict_world;

typedef struct {
    const uint8_t *data;
    size_t len;
} edict_view;

typedef struct {
    uint8_t *data;
    size_t len;
} edict_buffer;

uint32_t edict_abi_version(void);
int32_t  edict_create(edict_view config, edict_world **out);
int32_t  edict_submit(edict_world *w, edict_view command, edict_buffer *receipt_out);
int32_t  edict_step(edict_world *w);
int32_t  edict_state_hash(edict_world *w, edict_buffer *out);
int32_t  edict_checkpoint(edict_world *w, edict_buffer *out);
int32_t  edict_restore(edict_view checkpoint, edict_world **out);
void     edict_destroy(edict_world *w);
void     edict_buffer_free(edict_buffer buffer);

#ifdef __cplusplus
}
#endif

#endif /* EDICT_SDK_H */
