CREATE TABLE "FerrofinRequestStatsDaily" (
    "Day" TEXT NOT NULL,
    "UserKey" TEXT NOT NULL,
    "UserId" TEXT REFERENCES "Users" ("Id") ON DELETE CASCADE,
    "Platform" TEXT NOT NULL,
    "ClientApp" TEXT NOT NULL,
    "Category" TEXT NOT NULL,
    "Endpoint" TEXT NOT NULL,
    "RequestCount" INTEGER NOT NULL,
    "ErrorCount" INTEGER NOT NULL,
    "BytesSent" INTEGER NOT NULL,
    "LastSeenAt" TEXT NOT NULL,
    PRIMARY KEY ("Day", "UserKey", "Platform", "ClientApp", "Category", "Endpoint")
) WITHOUT ROWID;

CREATE INDEX "FerrofinIX_RequestStatsDaily_Day" ON "FerrofinRequestStatsDaily" ("Day");
CREATE INDEX "FerrofinIX_RequestStatsDaily_UserId" ON "FerrofinRequestStatsDaily" ("UserId");

CREATE TABLE "FerrofinClientRateDaily" (
    "Day" TEXT NOT NULL,
    "Platform" TEXT NOT NULL,
    "ClientApp" TEXT NOT NULL,
    "PeakRpm" INTEGER NOT NULL,
    "PeakMinuteAt" TEXT NOT NULL,
    "TotalRequests" INTEGER NOT NULL,
    "ErrorRequests" INTEGER NOT NULL,
    "LastSeenAt" TEXT NOT NULL,
    PRIMARY KEY ("Day", "Platform", "ClientApp")
) WITHOUT ROWID;
