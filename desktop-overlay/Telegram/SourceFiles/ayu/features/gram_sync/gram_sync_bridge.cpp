#include "ayu/features/gram_sync/gram_sync_bridge.h"
#include "ayu/features/gram_sync/gram_core.h"
#include "ayu/data/ayu_database.h"
#include "ayu/data/entities.h"
#include "ayu/libs/json.hpp"

#include <ctime>
#include <fstream>
#include <iomanip>
#include <map>
#include <set>
#include <sstream>
#include <tuple>

namespace Ayu::GramSync {

namespace {

int parseIsoToUnix(const std::string &iso) {
    if (iso.size() < 19) {
        return static_cast<int>(std::time(nullptr));
    }
    std::tm tm{};
    std::istringstream ss(iso.substr(0, 19));
    ss >> std::get_time(&tm, "%Y-%m-%dT%H:%M:%S");
    if (ss.fail()) {
        return static_cast<int>(std::time(nullptr));
    }
#ifdef _WIN32
    return static_cast<int>(_mkgmtime(&tm));
#else
    return static_cast<int>(timegm(&tm));
#endif
}

std::string unixToIso(int unixTs) {
    std::time_t t = unixTs > 0 ? static_cast<std::time_t>(unixTs) : std::time(nullptr);
    std::tm tm{};
#ifdef _WIN32
    gmtime_s(&tm, &t);
#else
    gmtime_r(&t, &tm);
#endif
    char buf[32];
    std::strftime(buf, sizeof(buf), "%Y-%m-%dT%H:%M:%SZ", &tm);
    return std::string(buf);
}

} // namespace

SyncBridge::SyncBridge(const std::string &serverUrl, const std::string &authToken)
    : _client(gram_core_client_new(serverUrl.c_str(), authToken.c_str())) {
}

SyncBridge::~SyncBridge() {
    if (_client) {
        gram_core_client_free(_client);
        _client = nullptr;
    }
}

bool SyncBridge::isValid() const noexcept {
    return _client != nullptr;
}

std::string SyncBridge::checkHealthJson() const {
    if (!_client) {
        return R"({"error":"client not initialized"})";
    }
    char *raw = gram_core_health_json(_client);
    if (!raw) {
        return R"({"error":"null response"})";
    }
    std::string out(raw);
    gram_core_free_string(raw);
    return out;
}

std::string SyncBridge::pullEventsJson(int64_t sinceSeq, int64_t limit) const {
    if (!_client) {
        return R"({"error":"client not initialized"})";
    }
    char *raw = gram_core_pull_sync_json(_client, sinceSeq, limit);
    if (!raw) {
        return R"({"error":"null response"})";
    }
    std::string out(raw);
    gram_core_free_string(raw);
    return out;
}

std::string SyncBridge::pushEventsJson(const std::string &payloadJson) const {
    if (!_client) {
        return R"({"error":"client not initialized"})";
    }
    char *raw = gram_core_push_events_json(_client, payloadJson.c_str());
    if (!raw) {
        return R"({"error":"null response"})";
    }
    std::string out(raw);
    gram_core_free_string(raw);
    return out;
}

SyncStats SyncBridge::pullIntoAyuDatabase(long long userId, int64_t sinceSeq) const {
    SyncStats stats;
    stats.nextSeq = sinceSeq;

    const auto raw = pullEventsJson(sinceSeq, 200);
    auto parsed = nlohmann::json::parse(raw, nullptr, false);
    if (parsed.is_discarded()) {
        stats.error = "invalid json from gram-core";
        return stats;
    }
    if (parsed.contains("error")) {
        stats.error = parsed["error"].get<std::string>();
        return stats;
    }

    if (parsed.contains("next_seq") && parsed["next_seq"].is_number_integer()) {
        stats.nextSeq = parsed["next_seq"].get<int64_t>();
    }

    if (!parsed.contains("events") || !parsed["events"].is_array()) {
        stats.ok = true;
        return stats;
    }

    for (const auto &ev : parsed["events"]) {
        const auto kind = ev.value("kind", "deleted");
        const auto chatId = ev.value("chat_id", 0LL);
        const auto msgId = ev.value("message_id", 0);
        const auto senderId = ev.value("sender_id", 0LL);
        const auto text = ev.value("text", std::string{});
        const auto msgDate = parseIsoToUnix(ev.value("message_date", std::string{}));
        const auto observedAt = parseIsoToUnix(ev.value("observed_at", std::string{}));

        if (kind == "edited") {
            EditedMessage msg;
            msg.userId = userId;
            msg.dialogId = chatId;
            msg.peerId = chatId;
            msg.fromId = senderId;
            msg.messageId = msgId;
            msg.date = msgDate;
            msg.editDate = observedAt;
            msg.entityCreateDate = observedAt;
            msg.text = text;
            AyuDatabase::addEditedMessage(msg);
            ++stats.pulledEdited;
        } else {
            DeletedMessage msg;
            msg.userId = userId;
            msg.dialogId = chatId;
            msg.peerId = chatId;
            msg.fromId = senderId;
            msg.messageId = msgId;
            msg.date = msgDate;
            msg.entityCreateDate = observedAt;
            msg.text = text;
            AyuDatabase::addDeletedMessage(msg);
            ++stats.pulledDeleted;
        }
    }

    stats.ok = true;
    return stats;
}

bool SyncBridge::pushDeletedMessage(
    long long chatId,
    int messageId,
    long long senderId,
    const std::string &text,
    int dateUnix) const {
    nlohmann::json payload = {
        {"events", {{
            {"chat_id", chatId},
            {"message_id", messageId},
            {"sender_id", senderId},
            {"kind", "deleted"},
            {"text", text},
            {"new_text", nullptr},
            {"message_date", unixToIso(dateUnix)},
        }}}
    };
    const auto resp = pushEventsJson(payload.dump());
    auto parsed = nlohmann::json::parse(resp, nullptr, false);
    return !parsed.is_discarded() && !parsed.contains("error");
}

namespace {

MergeStats runExternalMerge(
    const std::vector<std::string> &paths,
    long long userId,
    bool applyChanges,
    const SyncBridge *bridgeForCloud) {
    MergeStats stats;
    stats.filesCount = static_cast<int>(paths.size());
    if (paths.empty()) {
        stats.error = "No files selected";
        return stats;
    }

    // Deduplication caches across all selected phone DBs + local AyuDatabase
    std::map<long long, std::set<std::pair<int, std::string>>> deletedCache;
    std::map<std::pair<long long, int>, std::set<std::pair<int, std::string>>> editedCache;
    nlohmann::json cloudEvents = nlohmann::json::array();

    for (const auto &path : paths) {
        char *raw = gram_core_extract_external_events(path.c_str());
        if (!raw) {
            stats.error = "Failed to read file: " + path;
            return stats;
        }
        std::string jsonStr(raw);
        gram_core_free_string(raw);

        auto parsed = nlohmann::json::parse(jsonStr, nullptr, false);
        if (parsed.is_discarded() || !parsed.value("ok", false)) {
            stats.error = parsed.is_discarded()
                ? ("Invalid JSON from gram-core for " + path)
                : parsed.value("error", std::string("Unknown extraction error"));
            return stats;
        }

        if (!parsed.contains("records") || !parsed["records"].is_array()) {
            continue;
        }

        for (const auto &rec : parsed["records"]) {
            ++stats.totalFound;
            const auto kind = rec.value("kind", std::string("deleted"));
            const auto dialogId = rec.value("dialog_id", 0LL);
            const auto peerId = rec.value("peer_id", dialogId);
            const auto fromId = rec.value("from_id", 0LL);
            const auto topicId = rec.value("topic_id", 0LL);
            const auto msgId = rec.value("message_id", 0);
            const auto date = rec.value("date", 0);
            const auto editDate = rec.value("edit_date", 0);
            const auto createDate = rec.value("entity_create_date", 0);
            const auto text = rec.value("text", std::string{});

            if (kind == "edited") {
                const auto cacheKey = std::make_pair(dialogId, msgId);
                auto it = editedCache.find(cacheKey);
                if (it == editedCache.end()) {
                    std::set<std::pair<int, std::string>> existingSet;
                    const auto existing = AyuDatabase::getEditedMessages(userId, dialogId, msgId, 0, 0, 500);
                    for (const auto &e : existing) {
                        existingSet.emplace(e.editDate, e.text);
                    }
                    it = editedCache.emplace(cacheKey, std::move(existingSet)).first;
                }
                const auto revKey = std::make_pair(editDate, text);
                if (it->second.count(revKey) > 0) {
                    ++stats.skippedDuplicates;
                    continue;
                }
                it->second.insert(revKey);
                ++stats.newEdited;

                if (applyChanges) {
                    EditedMessage msg;
                    msg.userId = userId;
                    msg.dialogId = dialogId;
                    msg.peerId = peerId;
                    msg.fromId = fromId;
                    msg.topicId = topicId;
                    msg.messageId = msgId;
                    msg.date = date;
                    msg.editDate = editDate;
                    msg.entityCreateDate = createDate > 0 ? createDate : static_cast<int>(std::time(nullptr));
                    msg.text = text;
                    AyuDatabase::addEditedMessage(msg);

                    if (bridgeForCloud && bridgeForCloud->isValid()) {
                        cloudEvents.push_back({
                            {"chat_id", dialogId},
                            {"message_id", msgId},
                            {"sender_id", fromId},
                            {"kind", "edited"},
                            {"text", text},
                            {"new_text", nullptr},
                            {"message_date", unixToIso(date)},
                        });
                    }
                }
            } else {
                auto it = deletedCache.find(dialogId);
                if (it == deletedCache.end()) {
                    std::set<std::pair<int, std::string>> existingSet;
                    const auto existing = AyuDatabase::getDeletedMessages(userId, dialogId, 0, 0, 0, 5000);
                    for (const auto &d : existing) {
                        existingSet.emplace(d.messageId, d.text);
                    }
                    it = deletedCache.emplace(dialogId, std::move(existingSet)).first;
                }
                const auto delKey = std::make_pair(msgId, text);
                if (it->second.count(delKey) > 0) {
                    ++stats.skippedDuplicates;
                    continue;
                }
                it->second.insert(delKey);
                ++stats.newDeleted;

                if (applyChanges) {
                    DeletedMessage msg;
                    msg.userId = userId;
                    msg.dialogId = dialogId;
                    msg.peerId = peerId;
                    msg.fromId = fromId;
                    msg.topicId = topicId;
                    msg.messageId = msgId;
                    msg.date = date;
                    msg.editDate = editDate;
                    msg.entityCreateDate = createDate > 0 ? createDate : static_cast<int>(std::time(nullptr));
                    msg.text = text;
                    AyuDatabase::addDeletedMessage(msg);

                    if (bridgeForCloud && bridgeForCloud->isValid()) {
                        cloudEvents.push_back({
                            {"chat_id", dialogId},
                            {"message_id", msgId},
                            {"sender_id", fromId},
                            {"kind", "deleted"},
                            {"text", text},
                            {"new_text", nullptr},
                            {"message_date", unixToIso(date)},
                        });
                    }
                }
            }
        }
    }

    if (applyChanges && bridgeForCloud && bridgeForCloud->isValid() && !cloudEvents.empty()) {
        // Push in batches of 100
        for (size_t i = 0; i < cloudEvents.size(); i += 100) {
            nlohmann::json batch = nlohmann::json::array();
            const size_t end = std::min(cloudEvents.size(), i + 100);
            for (size_t j = i; j < end; ++j) {
                batch.push_back(cloudEvents[j]);
            }
            nlohmann::json payload = { {"events", batch} };
            const auto resp = bridgeForCloud->pushEventsJson(payload.dump());
            auto parsed = nlohmann::json::parse(resp, nullptr, false);
            if (!parsed.is_discarded() && !parsed.contains("error")) {
                stats.pushedToCloud += static_cast<int>(batch.size());
            }
        }
    }

    stats.ok = true;
    return stats;
}

} // namespace

MergeStats SyncBridge::previewExternalDatabases(
    const std::vector<std::string> &paths,
    long long userId) {
    return runExternalMerge(paths, userId, false, nullptr);
}

MergeStats SyncBridge::mergeExternalDatabases(
    const std::vector<std::string> &paths,
    long long userId,
    bool pushToCloud) const {
    return runExternalMerge(paths, userId, true, pushToCloud ? this : nullptr);
}

bool SyncBridge::scheduleOnline(
    int64_t executeAtUnix,
    int64_t durationSec,
    const std::string &label,
    std::string *outError) const {
    if (!_client) {
        if (outError) *outError = "client not initialized";
        return false;
    }
    char *raw = gram_core_schedule_online_json(_client, executeAtUnix, durationSec, label.c_str());
    if (!raw) {
        if (outError) *outError = "null response";
        return false;
    }
    std::string str(raw);
    gram_core_free_string(raw);
    auto parsed = nlohmann::json::parse(str, nullptr, false);
    if (parsed.is_discarded() || !parsed.value("ok", false)) {
        if (outError) {
            *outError = parsed.is_discarded() ? "invalid json" : parsed.value("error", std::string("failed"));
        }
        return false;
    }
    return true;
}

std::string SyncBridge::listScheduledOnlineJson() const {
    if (!_client) {
        return R"({"error":"client not initialized"})";
    }
    char *raw = gram_core_list_scheduled_online_json(_client);
    if (!raw) {
        return R"({"error":"null response"})";
    }
    std::string str(raw);
    gram_core_free_string(raw);
    return str;
}

bool SyncBridge::deleteScheduledOnline(int64_t id) const {
    if (!_client) {
        return false;
    }
    char *raw = gram_core_delete_scheduled_online_json(_client, id);
    if (!raw) {
        return false;
    }
    std::string str(raw);
    gram_core_free_string(raw);
    auto parsed = nlohmann::json::parse(str, nullptr, false);
    return !parsed.is_discarded() && parsed.value("ok", false);
}

bool SyncBridge::exportLocalDatabaseToJson(
    const std::string &outPath,
    long long userId,
    int *outCount,
    std::string *outError) {
    try {
        const auto deleted = AyuDatabase::getDeletedMessages(userId, 0, 0, 0, 0, 50000);
        nlohmann::json delArr = nlohmann::json::array();
        for (const auto &d : deleted) {
            delArr.push_back({
                {"dialogId", d.dialogId},
                {"peerId", d.peerId},
                {"fromId", d.fromId},
                {"topicId", d.topicId},
                {"messageId", d.messageId},
                {"date", d.date},
                {"editDate", d.editDate},
                {"entityCreateDate", d.entityCreateDate},
                {"text", d.text},
            });
        }
        nlohmann::json root = {
            {"version", 1},
            {"exported_at", unixToIso(static_cast<int>(std::time(nullptr)))},
            {"deleted", delArr},
            {"edited", nlohmann::json::array()},
        };
        std::ofstream ofs(outPath, std::ios::binary | std::ios::trunc);
        if (!ofs.is_open()) {
            if (outError) *outError = "Cannot open file for writing";
            return false;
        }
        ofs << root.dump(2);
        if (outCount) *outCount = static_cast<int>(delArr.size());
        return true;
    } catch (const std::exception &ex) {
        if (outError) *outError = ex.what();
        return false;
    }
}

bool SyncBridge::trackUser(int64_t userId, const std::string &label) const {
    if (!_client) return false;
    char *raw = gram_core_track_user_json(_client, userId, label.c_str());
    if (!raw) return false;
    const auto parsed = nlohmann::json::parse(raw, nullptr, false);
    gram_core_free_string(raw);
    return !parsed.is_discarded() && parsed.value("ok", false);
}

bool SyncBridge::untrackUser(int64_t userId) const {
    if (!_client) return false;
    char *raw = gram_core_untrack_user_json(_client, userId);
    if (!raw) return false;
    const auto parsed = nlohmann::json::parse(raw, nullptr, false);
    gram_core_free_string(raw);
    return !parsed.is_discarded() && parsed.value("ok", false);
}

std::string SyncBridge::listOnlineTrackerJson(int64_t userId) const {
    if (!_client) return R"({"error":"client not initialized"})";
    char *raw = gram_core_list_online_tracker_json(_client, userId);
    if (!raw) return R"({"error":"null response"})";
    std::string out(raw);
    gram_core_free_string(raw);
    return out;
}

extern "C" {
    char* gram_core_list_excluded_chats_json(const GramSyncClient* client);
    char* gram_core_exclude_chat_json(const GramSyncClient* client, int64_t chat_id, bool purge);
    char* gram_core_unexclude_chat_json(const GramSyncClient* client, int64_t chat_id);
}

std::vector<int64_t> SyncBridge::listExcludedChats() const {
    std::vector<int64_t> out;
    if (!_client) return out;
    char *raw = gram_core_list_excluded_chats_json(_client);
    if (!raw) return out;
    const auto parsed = nlohmann::json::parse(raw, nullptr, false);
    gram_core_free_string(raw);
    if (!parsed.is_discarded() && parsed.contains("chat_ids") && parsed["chat_ids"].is_array()) {
        for (const auto &id : parsed["chat_ids"]) {
            if (id.is_number_integer()) {
                out.push_back(id.get<int64_t>());
            }
        }
    }
    return out;
}

bool SyncBridge::setChatExcluded(int64_t chatId, bool excluded, bool purge) const {
    if (!_client) return false;
    char *raw = excluded
        ? gram_core_exclude_chat_json(_client, chatId, purge)
        : gram_core_unexclude_chat_json(_client, chatId);
    if (!raw) return false;
    const auto parsed = nlohmann::json::parse(raw, nullptr, false);
    gram_core_free_string(raw);
    return !parsed.is_discarded() && parsed.value("ok", false);
}

bool SyncBridge::getAlwaysOnline() const {
    if (!_client) return false;
    char *raw = gram_core_get_always_online_json(_client);
    if (!raw) return false;
    const auto parsed = nlohmann::json::parse(raw, nullptr, false);
    gram_core_free_string(raw);
    return !parsed.is_discarded() && parsed.value("enabled", false);
}

bool SyncBridge::setAlwaysOnline(bool enabled) const {
    if (!_client) return false;
    char *raw = gram_core_set_always_online_json(_client, enabled);
    if (!raw) return false;
    const auto parsed = nlohmann::json::parse(raw, nullptr, false);
    gram_core_free_string(raw);
    return !parsed.is_discarded() && parsed.value("ok", false);
}

std::string SyncBridge::listFakeNotificationsJson() const {
    if (!_client) return R"({"items":[]})";
    char *raw = gram_core_list_fake_notifications_json(_client);
    if (!raw) return R"({"items":[]})";
    std::string out(raw);
    gram_core_free_string(raw);
    return out;
}

bool SyncBridge::createFakeNotification(const std::string &payloadJson) const {
    if (!_client) return false;
    char *raw = gram_core_create_fake_notification_json(_client, payloadJson.c_str());
    if (!raw) return false;
    const auto parsed = nlohmann::json::parse(raw, nullptr, false);
    gram_core_free_string(raw);
    return !parsed.is_discarded() && parsed.value("ok", false);
}

bool SyncBridge::ackFakeNotification(int64_t id, const std::string &target) const {
    if (!_client) return false;
    char *raw = gram_core_ack_fake_notification_json(_client, id, target.c_str());
    if (!raw) return false;
    const auto parsed = nlohmann::json::parse(raw, nullptr, false);
    gram_core_free_string(raw);
    return !parsed.is_discarded() && parsed.value("ok", false);
}

} // namespace Ayu::GramSync
