#pragma once

#include <cstdint>
#include <string>
#include <vector>

struct GramSyncClient;

namespace Ayu::GramSync {

struct SyncStats {
    int64_t nextSeq = 0;
    int pulledDeleted = 0;
    int pulledEdited = 0;
    bool ok = false;
    std::string error;
};

struct MergeStats {
    int filesCount = 0;
    int totalFound = 0;
    int newDeleted = 0;
    int newEdited = 0;
    int skippedDuplicates = 0;
    int pushedToCloud = 0;
    bool ok = false;
    std::string error;
};

class SyncBridge final {
public:
    SyncBridge(const std::string &serverUrl, const std::string &authToken);
    ~SyncBridge();

    SyncBridge(const SyncBridge &) = delete;
    SyncBridge &operator=(const SyncBridge &) = delete;

    [[nodiscard]] bool isValid() const noexcept;
    [[nodiscard]] std::string checkHealthJson() const;
    [[nodiscard]] std::string pullEventsJson(int64_t sinceSeq, int64_t limit = 100) const;
    [[nodiscard]] std::string pushEventsJson(const std::string &payloadJson) const;

    /// Pulls missed deletions/edits from the 24/7 server and inserts them into AyuDatabase.
    [[nodiscard]] SyncStats pullIntoAyuDatabase(long long userId, int64_t sinceSeq) const;

    /// Pushes a single locally-captured deletion up to the 24/7 server for two-way sync.
    bool pushDeletedMessage(
        long long chatId,
        int messageId,
        long long senderId,
        const std::string &text,
        int dateUnix) const;

    /// Inspects external phone databases (.db / .json) and computes deduplicated preview stats.
    [[nodiscard]] static MergeStats previewExternalDatabases(
        const std::vector<std::string> &paths,
        long long userId);

    /// Merges external phone databases (.db / .json) into AyuDatabase without duplicates,
    /// optionally pushing new records up to the 24/7 Cloud Sync server.
    [[nodiscard]] MergeStats mergeExternalDatabases(
        const std::vector<std::string> &paths,
        long long userId,
        bool pushToCloud) const;

    /// Schedules an online presence pulse on the 24/7 Cloud Sync server.
    [[nodiscard]] bool scheduleOnline(
        int64_t executeAtUnix,
        int64_t durationSec,
        const std::string &label,
        std::string *outError = nullptr) const;

    /// Lists pending scheduled online tasks as JSON from the 24/7 server.
    [[nodiscard]] std::string listScheduledOnlineJson() const;

    /// Cancels a pending scheduled online task by id on the 24/7 server.
    [[nodiscard]] bool deleteScheduledOnline(int64_t id) const;

    /// Enables 24/7 online/offline tracking for a Telegram user ID.
    [[nodiscard]] bool trackUser(int64_t userId, const std::string &label) const;

    /// Disables 24/7 online/offline tracking for a Telegram user ID.
    [[nodiscard]] bool untrackUser(int64_t userId) const;

    /// Lists tracked users and status change events as JSON.
    [[nodiscard]] std::string listOnlineTrackerJson(int64_t userId = 0) const;

    /// Fetches excluded chat IDs from the 24/7 Cloud Sync server.
    [[nodiscard]] std::vector<int64_t> listExcludedChats() const;

    /// Sets or clears chat exclusion on the 24/7 Cloud Sync server.
    [[nodiscard]] bool setChatExcluded(int64_t chatId, bool excluded, bool purge = false) const;

    [[nodiscard]] bool getAlwaysOnline() const;
    [[nodiscard]] bool setAlwaysOnline(bool enabled) const;
    [[nodiscard]] std::string listFakeNotificationsJson() const;
    [[nodiscard]] bool createFakeNotification(const std::string &payloadJson) const;
    [[nodiscard]] bool ackFakeNotification(int64_t id, const std::string &target = "desktop") const;

    /// Exports local deleted/edited messages into a portable `.json` backup.
    [[nodiscard]] static bool exportLocalDatabaseToJson(
        const std::string &outPath,
        long long userId,
        int *outCount = nullptr,
        std::string *outError = nullptr);

private:
    GramSyncClient *_client = nullptr;
};

} // namespace Ayu::GramSync
