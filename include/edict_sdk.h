/*
 * EDICT native interface, ABI version 2 (Addendum 01 E12.1 ED-A024; ED-AT-34).
 *
 * The operations of base section 21 and Addendum 01 E12.1, each taking and giving the JSON-compatible contract of
 * base section 5.2 (UTF-8, canonical encoding).
 *
 * Status: every operation returns a fixed-width status, EDICT_OK (0) on success or the error's code below. When the
 * caller passes an `out` buffer, the library writes the result into it on success, and on failure the structured
 * error of spec 21.2: {"status":"error","code":"...","message":"...","details":...}.
 *
 * Ownership and lifetime:
 *  - an edict_view is borrowed for the duration of the call only and never retained;
 *  - an edict_buffer the library writes belongs to the caller until it is passed once to edict_buffer_free;
 *    freeing a buffer whose data is NULL does nothing;
 *  - an edict_world handle (a branch is a world handle too) is released once, by edict_destroy or edict_close,
 *    and is not used after;
 *  - edict_live_buffers and edict_live_handles count what the caller still holds (a client's leak check).
 *
 * Threading: one handle is not safe for concurrent use; the caller serializes the calls on it. Different handles
 * may be used from different threads at once. No exception or panic crosses the interface: an internal failure
 * is EDICT_INTERNAL_ERROR.
 */
#ifndef EDICT_SDK_H
#define EDICT_SDK_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define EDICT_ABI_VERSION      2u

#define EDICT_OK                    0
#define EDICT_INVALID_SCHEMA        1
#define EDICT_INVALID_ARGUMENT      1 /* = EDICT_INVALID_SCHEMA: a missing or malformed argument */
#define EDICT_UNKNOWN_REFERENCE     2
#define EDICT_NOT_AUTHORISED        3
#define EDICT_PRECONDITION_FAILED   4
#define EDICT_INSUFFICIENT_RESOURCE 5
#define EDICT_REVISION_CONFLICT     6
#define EDICT_DUPLICATE_CONFLICT    7
#define EDICT_INVALID_TRANSITION    8
#define EDICT_INCOMPATIBLE_VERSION  9
#define EDICT_WORK_LIMIT_REACHED    10
#define EDICT_STALE_CURSOR          11
#define EDICT_HISTORY_GAP           12
#define EDICT_PROVIDER_UNAVAILABLE  13
#define EDICT_MISSING_CAPABILITY    14
#define EDICT_UNSUPPORTED           15
#define EDICT_INTERNAL_ERROR        99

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

/* Base section 21 */
int32_t edict_validate_content(edict_view package, edict_buffer *out);
/* config: a world package ({"format":"edict.world_package",...}) or {world_id, seed, profile?, resources?, content?} */
int32_t edict_create(edict_view config, edict_world **world_out, edict_buffer *out);
int32_t edict_submit(edict_world *w, edict_view command, edict_buffer *out);
int32_t edict_step(edict_world *w, edict_buffer *out);
/* work_limit < 0: none */
int32_t edict_advance_to(edict_world *w, int64_t target_tick, int64_t work_limit, edict_buffer *out);
/* observer: {"id","unrestricted","policies"}; an empty view is the host, unrestricted */
int32_t edict_query(edict_world *w, edict_view query, edict_view observer, edict_buffer *out);
/* request: {"after", "through"?, "filter"?, "observer"?, "limit"?, "scope"?} */
int32_t edict_read_events(edict_world *w, edict_view request, edict_buffer *out);
/* filter: {"kind"?} */
int32_t edict_read_pending_tasks(edict_world *w, edict_view filter, edict_buffer *out);
int32_t edict_checkpoint(edict_world *w, edict_buffer *out);
/* config: as for edict_create, naming the content the checkpoint was written under */
int32_t edict_restore(edict_view config, edict_view checkpoint, edict_world **world_out, edict_buffer *out);
int32_t edict_state_hash(edict_world *w, edict_buffer *out);
/* close_world (and close_branch for a branch handle): releases the handle */
int32_t edict_close(edict_world *w, edict_buffer *out);
void    edict_destroy(edict_world *w);

/* Addendum 01 E12.1 */
int32_t edict_describe(edict_world *w, edict_buffer *out);
int32_t edict_get_frontier(edict_world *w, edict_buffer *out);
/* operation_id: the id's text */
int32_t edict_command_status(edict_world *w, edict_view operation_id, edict_buffer *out);
/* request: {"operation_id", "reason"?} */
int32_t edict_cancel_command(edict_world *w, edict_view request, edict_buffer *out);
int32_t edict_validate_operation(edict_world *w, edict_view intent, edict_buffer *out);
/* request: {"requests": [...], "work_limit"?} */
int32_t edict_resolve_boundary(edict_world *w, edict_view request, edict_buffer *out);
int32_t edict_read_windows(edict_world *w, edict_view observer, edict_buffer *out);
int32_t edict_read_pending_operations(edict_world *w, edict_view observer, edict_buffer *out);
/* request: {"actor", "observer"}: the content actions of the actor with the eligibility the observer may read (ED-A019) */
int32_t edict_enumerate_operations(edict_world *w, edict_view request, edict_buffer *out);
/* request: {"scope", "provider"} */
int32_t edict_register_decision_provider(edict_world *w, edict_view request, edict_buffer *out);
int32_t edict_transfer_decision_authority(edict_world *w, edict_view request, edict_buffer *out);
/* request: {"source": "current" | {"tick": n} | {"checkpoint": {...}}, "model_version"?, "seed"?, "task_results"?} */
int32_t edict_create_branch(edict_world *w, edict_view request, edict_world **branch_out, edict_buffer *out);

/* Buffers and leak checks */
void    edict_buffer_free(edict_buffer buffer);
int64_t edict_live_buffers(void);
int64_t edict_live_handles(void);

#ifdef __cplusplus
}
#endif

#endif /* EDICT_SDK_H */
