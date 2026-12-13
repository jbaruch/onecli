import { toolFactory, type AppPermissionDefinition } from "./types";

const tool = toolFactory("api.trakt.tv");

export const traktPermissions: AppPermissionDefinition = {
  provider: "trakt",
  groups: [
    {
      category: "read",
      tools: [tool("read_all", "Read Trakt", "Read Trakt data", "/*", ["GET"])],
    },
    {
      category: "write",
      tools: [
        tool(
          "write_sync",
          "Change sync data",
          "Modify Trakt sync data",
          "/sync/*",
          ["POST", "PUT", "PATCH", "DELETE"],
        ),
      ],
    },
  ],
};
