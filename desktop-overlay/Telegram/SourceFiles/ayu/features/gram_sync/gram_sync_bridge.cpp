#include "ayu/features/gram_sync/gram_sync_bridge.h"
#include "ayu/features/gram_sync/gram_core.h"
#include "ayu/data/ayu_database.h"
#include "ayu/data/entities.h"
#include "ayu/libs/json.hpp"

#include <ctime>
#include <iomanip>
#include <sstream>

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

} // namespace Ayu::GramSync
