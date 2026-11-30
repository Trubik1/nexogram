#pragma once

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct GramSyncClient GramSyncClient;

GramSyncClient* gram_core_client_new(const char* base_url, const char* auth_token);
void gram_core_client_free(GramSyncClient* client);

char* gram_core_health_json(const GramSyncClient* client);
char* gram_core_pull_sync_json(const GramSyncClient* client, int64_t since_seq, int64_t limit);
char* gram_core_push_events_json(const GramSyncClient* client, const char* payload_json);
void gram_core_free_string(char* s);

#ifdef __cplusplus
}
#endif
