-- 0056: add FerrofinPlayEvents, one row per playback session, for the admin
-- playback statistics (plays per user, watch time per item).
-- Purely additive: the table starts empty and the previous version never reads it.
-- PlayKey is the client's PlaySessionId (or "{SessionId}:{ItemId}" when absent);
-- ItemId intentionally has no FK so history survives item deletion; UserId
-- cascades on delete; Status is in ('playing', 'stopped', 'abandoned').
CREATE TABLE "FerrofinPlayEvents" (
    "PlayKey"            TEXT NOT NULL PRIMARY KEY,
    "UserId"             TEXT NOT NULL REFERENCES "Users" ("Id") ON DELETE CASCADE,
    "ItemId"             TEXT NOT NULL,
    "StartedAt"          TEXT NOT NULL,
    "LastReportAt"       TEXT NOT NULL,
    "StoppedAt"          TEXT NULL,
    "StartPositionTicks" INTEGER NOT NULL DEFAULT 0,
    "MaxPositionTicks"   INTEGER NOT NULL DEFAULT 0,
    "EndPositionTicks"   INTEGER NULL,
    "PlayMethod"         TEXT NULL,
    "Client"             TEXT NULL,
    "DeviceId"           TEXT NULL,
    "Status"             TEXT NOT NULL DEFAULT 'playing'
) WITHOUT ROWID;

CREATE INDEX "FerrofinIX_PlayEvents_UserId_StartedAt"
    ON "FerrofinPlayEvents" ("UserId", "StartedAt", "ItemId", "StartPositionTicks", "MaxPositionTicks");
CREATE INDEX "FerrofinIX_PlayEvents_ItemId_StartedAt"
    ON "FerrofinPlayEvents" ("ItemId", "StartedAt", "UserId", "StartPositionTicks", "MaxPositionTicks");
CREATE INDEX "FerrofinIX_PlayEvents_StartedAt"
    ON "FerrofinPlayEvents" ("StartedAt", "ItemId", "UserId", "StartPositionTicks", "MaxPositionTicks");
CREATE INDEX "FerrofinIX_PlayEvents_Playing"
    ON "FerrofinPlayEvents" ("LastReportAt") WHERE "Status" = 'playing';
