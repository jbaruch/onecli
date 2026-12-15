-- A reservation prevents reuse while an issued pair awaits verification or promotion.
CREATE TABLE "trakt_rotations" (
    "connection_id" TEXT PRIMARY KEY REFERENCES "app_connections"("id") ON DELETE CASCADE ON UPDATE CASCADE,
    "generation" TEXT NOT NULL,
    "wrapped_key" TEXT NOT NULL,
    "pair" TEXT
);
