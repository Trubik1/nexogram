#pragma once

#include <cstdint>
#include <string>

struct GramSyncClient;

namespace Ayu::GramSync {

struct SyncStats {
    int64_t nextSeq = 0;
    int pulledDeleted = 0;
    int pulledEdited = 0;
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

private:
    GramSyncClient *_client = nullptr;
};

} // namespace Ayu::GramSync
