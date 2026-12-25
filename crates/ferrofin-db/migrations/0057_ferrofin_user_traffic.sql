-- 0057: add FerrofinUserTrafficDaily, per-user daily (+08:00) outbound traffic
-- rollups for admin playback & bandwidth anomaly detection.
-- Purely additive: previous versions never read this table; UserId cascades on
-- delete. Day is formatted as YYYY-MM-DD in +08:00 (matching FerrofinPlayEvents).
CREATE TABLE "FerrofinUserTrafficDaily" (
    "UserId"         TEXT NOT NULL REFERENCES "Users" ("Id") ON DELETE CASCADE,
    "Day"            TEXT NOT NULL,
    "BytesSent"      INTEGER NOT NULL DEFAULT 0,
    "MediaBytesSent" INTEGER NOT NULL DEFAULT 0,
    "RequestCount"   INTEGER NOT NULL DEFAULT 0,
    "LastTrafficAt"  TEXT NOT NULL,
    PRIMARY KEY ("UserId", "Day")
) WITHOUT ROWID;

CREATE INDEX "FerrofinIX_UserTrafficDaily_Day_Bytes"
    ON "FerrofinUserTrafficDaily" ("Day", "BytesSent" DESC, "UserId");
