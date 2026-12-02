#ifndef RH_CORDIS_HOST_H
#define RH_CORDIS_HOST_H
#include "cordis.h"
#ifdef __cplusplus
extern "C" {
#endif
typedef struct CordisRuntime CordisRuntime;
typedef struct CordisHandle CordisHandle;
/* All slices and output callbacks are borrowed for the duration of the operation.
   Free handles once and only after their last concurrent use. install retains its own
   plugin reference, so the caller may free its handle immediately afterwards.
   Callback pointers must remain executable until the descriptor's release callback returns. */
uint32_t CORDIS_CALL cordis_host_abi_version(void);
int32_t CORDIS_CALL cordis_host_new(CordisSlice capabilities_json,CordisRuntime **out);
void CORDIS_CALL cordis_host_free(CordisRuntime *);
int32_t CORDIS_CALL cordis_plugin_adopt(const CordisPluginV2 *,CordisHandle **out);
int32_t CORDIS_CALL cordis_plugin_load(CordisSlice path,CordisHandle **out);
void CORDIS_CALL cordis_plugin_free(CordisHandle *);
/* 0 active, 1 waiting, 2 unsupported, 3 failed, -1 error. replace=1 requires an active plugin. */
int32_t CORDIS_CALL cordis_install(const CordisRuntime *,const CordisHandle *,uint8_t replace);
/* Switch the entire old provider to the selected candidate. timeout_ms covers preparation,
   draining and transfer; synchronous plugin callbacks must cooperate with the deadline. */
int32_t CORDIS_CALL cordis_switch_provider(const CordisRuntime *,CordisSlice old_id,const CordisHandle *candidate,uint32_t timeout_ms);
/* Retry a failed provider, preserving the original instance after a failed rollback resume. */
int32_t CORDIS_CALL cordis_retry(const CordisRuntime *,CordisSlice id);
int32_t CORDIS_CALL cordis_unmount(const CordisRuntime *,CordisSlice id);
int32_t CORDIS_CALL cordis_diagnostics(const CordisRuntime *,CordisWrite,void *);
/* CORDIS_RETRY_SWITCHING means a provider in this call is draining. */
int32_t CORDIS_CALL cordis_call(const CordisRuntime *,CordisSlice id,CordisSlice version_req,CordisSlice input,CordisWrite,void *);
int32_t CORDIS_CALL cordis_error(CordisWrite,void *);
#ifdef __cplusplus
}
#endif
#endif
