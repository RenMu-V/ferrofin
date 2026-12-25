ALTER TABLE "FerrofinPlayEvents" ADD COLUMN "Device" TEXT;
ALTER TABLE "FerrofinPlayEvents" ADD COLUMN "Platform" TEXT;
ALTER TABLE "FerrofinPlayEvents" ADD COLUMN "ClientApp" TEXT;
ALTER TABLE "FerrofinPlayEvents" ADD COLUMN "UserAgent" TEXT;

CREATE TABLE "FerrofinClientStatsDaily" (
    "UserId" TEXT NOT NULL REFERENCES "Users" ("Id") ON DELETE CASCADE,
    "Day" TEXT NOT NULL,
    "Platform" TEXT NOT NULL,
    "ClientApp" TEXT NOT NULL,
    "RawClient" TEXT NOT NULL,
    "Device" TEXT NOT NULL,
    "UserAgent" TEXT NOT NULL,
    "BytesSent" INTEGER NOT NULL,
    "MediaBytesSent" INTEGER NOT NULL,
    "RequestCount" INTEGER NOT NULL,
    "LastSeenAt" TEXT NOT NULL,
    PRIMARY KEY ("UserId", "Day", "Platform", "ClientApp", "RawClient", "Device", "UserAgent")
) WITHOUT ROWID;

CREATE INDEX "FerrofinIX_ClientStatsDaily_Day" ON "FerrofinClientStatsDaily" ("Day");
