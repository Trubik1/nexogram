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
char* gram_core_inspect_external_db(const char* file_path);
char* gram_core_extract_external_events(const char* file_path);
char* gram_core_schedule_online_json(const GramSyncClient* client, int64_t execute_at_unix, int64_t duration_sec, const char* label);
char* gram_core_list_scheduled_online_json(const GramSyncClient* client);
char* gram_core_delete_scheduled_online_json(const GramSyncClient* client, int64_t id);
char* gram_core_track_user_json(const GramSyncClient* client, int64_t user_id, const char* label);
char* gram_core_untrack_user_json(const GramSyncClient* client, int64_t user_id);
char* gram_core_list_online_tracker_json(const GramSyncClient* client, int64_t user_id);
char* gram_core_ai_chat_json(const char* request_json);
char* gram_core_get_always_online_json(const GramSyncClient* client);
char* gram_core_set_always_online_json(const GramSyncClient* client, bool enabled);
char* gram_core_list_fake_notifications_json(const GramSyncClient* client);
char* gram_core_create_fake_notification_json(const GramSyncClient* client, const char* payload_json);
char* gram_core_ack_fake_notification_json(const GramSyncClient* client, int64_t id, const char* target);
void gram_core_free_string(char* s);

#ifdef __cplusplus
}
#endif
