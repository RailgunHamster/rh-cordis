#ifndef RH_CORDIS_H
#define RH_CORDIS_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
#ifdef _WIN32
#define CORDIS_EXPORT __declspec(dllexport)
#define CORDIS_CALL __cdecl
#else
#define CORDIS_EXPORT __attribute__((visibility("default")))
#define CORDIS_CALL
#endif
#define CORDIS_ABI_V2 2u
#define CORDIS_RETRY_SWITCHING (-2)
typedef struct { const uint8_t *ptr; size_t len; } CordisSlice;
typedef int32_t (CORDIS_CALL *CordisWrite)(void *, CordisSlice);
typedef int32_t (CORDIS_CALL *CordisInvoke)(void *, CordisSlice, CordisSlice, CordisWrite, void *);
typedef struct { uint32_t abi_version, struct_size; void *context; CordisInvoke invoke; } CordisHostV2;
/* Stateful instances start paused and set all three callbacks. Stateless instances
   leave all three null. The host zeroes and copies this table. Export pauses private
   writers. Resume starts the selected instance or restores the source on rollback.
   All three return zero on success. */
typedef struct {
  int32_t (CORDIS_CALL *export_state)(void *instance, CordisWrite write, void *out);
  int32_t (CORDIS_CALL *import_state)(void *instance, CordisSlice state);
  int32_t (CORDIS_CALL *resume)(void *instance);
} CordisHandoverV2;
typedef struct {
  uint32_t abi_version, struct_size;
  CordisSlice manifest;
  void *user;
  int32_t (CORDIS_CALL *start)(void *user, const CordisHostV2 *, void **instance, CordisHandoverV2 *handover);
  CordisInvoke call;
  void (CORDIS_CALL *stop)(void *instance);
  void (CORDIS_CALL *release)(void *user);
} CordisPluginV2;
/* Manifest is UTF-8 JSON. The descriptor must be readable through registration.
   Output writers are synchronous; never retain the writer, output context or input.
   The host table survives until stop returns. Stop must join plugin-owned work.
   Start/call return 0 on success. On failed start, a non-null instance is stopped.
   Ordinary successful calls may overlap. Propagate CORDIS_RETRY_SWITCHING on a
   temporarily unavailable dependency. Never unwind exceptions across this ABI. */
CORDIS_EXPORT const CordisPluginV2 *CORDIS_CALL cordis_plugin_v2(void);
#ifdef __cplusplus
}
#endif
#endif
