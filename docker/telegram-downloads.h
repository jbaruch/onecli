// Byte and slot limits for the local Bot API's active TDLib downloads.
#pragma once

#include <algorithm>
#include <cstdint>

namespace telegram_bot_api {

struct DownloadBudget {
  static constexpr std::int64_t ordinary = 20 << 20;
  static constexpr std::int64_t video = 2000000000;
  std::int64_t limit;
  std::int64_t downloaded;

  bool update(std::int64_t bytes) {
    // Once oversized, keep refusing it until TDLib confirms cancellation.
    if (downloaded <= limit) {
      downloaded = bytes;
    }
    return downloaded <= limit;
  }

  std::uint64_t remaining() const {
    // downloadFile asks for limit + 1 to distinguish a full file from a
    // truncated prefix. TDLib's PartsManager can fetch whole 512 KiB parts.
    constexpr std::int64_t part = 512 << 10;
    const auto reserved = (limit / part + 1) * part;
    return std::max<std::int64_t>(0, reserved - downloaded);
  }
};

// Called on the Client actor before inserting the query into its listener map.
template <class Listeners>
int admit_download(const Listeners &active, int file_id, const DownloadBudget &incoming,
                   std::uint64_t available) {
  int same_class = 0;
  auto required = incoming.remaining();
  for (const auto &entry : active) {
    if (entry.first == file_id) {
      return 409;
    }
    const auto &budget = entry.second.budget;
    same_class += budget.limit == incoming.limit;
    required += budget.remaining();
  }
  if (same_class >= (incoming.limit == DownloadBudget::video ? 1 : 2)) {
    return 409;
  }
  return available < required ? 507 : 200;
}

}  // namespace telegram_bot_api
