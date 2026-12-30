#include "../../docker/telegram-downloads.h"

#include <cassert>
#include <map>

int main() {
  using namespace telegram_bot_api;
  struct Listener { DownloadBudget budget; };
  std::map<int, Listener> active;
  DownloadBudget movie{DownloadBudget::video, 0};
  DownloadBudget ordinary{DownloadBudget::ordinary, 0};
  auto start = [&](int id, DownloadBudget budget, std::uint64_t free) {
    int status = admit_download(active, id, budget, free);
    if (status == 200) {
      active.emplace(id, Listener{budget});
    }
    return status;
  };

  const auto enough = movie.remaining() + 2 * ordinary.remaining();
  assert(start(1, movie, enough) == 200);
  assert(start(2, movie, enough) == 409);
  assert(start(1, ordinary, enough) == 409);
  assert(start(2, ordinary, 2010000000) == 507);
  assert(start(2, ordinary, enough) == 200);
  assert(active.at(1).budget.update(500000000));
  // The 500 MB already written is reflected in free space and charged only once.
  assert(start(3, ordinary, enough - 500000001) == 507);
  assert(start(3, ordinary, enough - 500000000) == 200);
  assert(start(4, ordinary, enough) == 409);
  assert(active.at(2).budget.update(DownloadBudget::ordinary));
  assert(!active.at(3).budget.update(DownloadBudget::ordinary + 1));
  assert(!active.at(3).budget.update(0));  // Cancellation reset its partial bytes.
  active.erase(3);
  assert(start(4, ordinary, enough) == 200);
}
