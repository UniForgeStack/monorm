-- The 0.1.5 release made this database: schema.prisma with the imports of the auth and admin apps (unprefixed), makemigrations and migrate.
-- The dump is the schema and the one monorm_migrations row, as 0.1.5 wrote them.
CREATE TABLE monorm_migrations (name text PRIMARY KEY, checksum text NOT NULL, applied_at text NOT NULL DEFAULT CURRENT_TIMESTAMP, baseline integer NOT NULL DEFAULT 0, ops_done integer NOT NULL DEFAULT 0, ops_total integer NOT NULL DEFAULT 0, started integer);
CREATE TABLE IF NOT EXISTS "user" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "username" TEXT NOT NULL,
    "email" TEXT NOT NULL,
    "password" TEXT NOT NULL,
    "is_active" INTEGER NOT NULL DEFAULT (true),
    "is_superuser" INTEGER NOT NULL DEFAULT (false),
    "last_login" TEXT,
    "date_joined" TEXT NOT NULL DEFAULT (CURRENT_TIMESTAMP),
    CONSTRAINT "user_username_key" UNIQUE ("username")
);
CREATE TABLE IF NOT EXISTS "role" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "name" TEXT NOT NULL,
    CONSTRAINT "role_name_key" UNIQUE ("name")
);
CREATE TABLE IF NOT EXISTS "permission" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "label" TEXT NOT NULL,
    "codename" TEXT NOT NULL,
    "name" TEXT NOT NULL,
    CONSTRAINT "permission_label_codename_key" UNIQUE ("label", "codename")
);
CREATE TABLE IF NOT EXISTS "rolepermission" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "role_id" INTEGER NOT NULL,
    "permission_id" INTEGER NOT NULL,
    CONSTRAINT "rolepermission_role_id_permission_id_key" UNIQUE ("role_id", "permission_id"),
    CONSTRAINT "rolepermission_role_id_fkey" FOREIGN KEY ("role_id") REFERENCES "role" ("id") ON DELETE CASCADE,
    CONSTRAINT "rolepermission_permission_id_fkey" FOREIGN KEY ("permission_id") REFERENCES "permission" ("id") ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS "adminlogentry" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "at" TEXT NOT NULL DEFAULT (CURRENT_TIMESTAMP),
    "user_key" TEXT NOT NULL,
    "action" TEXT NOT NULL,
    "resource" TEXT NOT NULL,
    "record_key" TEXT NOT NULL,
    "record_label" TEXT NOT NULL,
    "changes" TEXT
);
CREATE TABLE IF NOT EXISTS "userpreference" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "user_key" TEXT NOT NULL,
    "name" TEXT NOT NULL,
    "value" TEXT NOT NULL,
    CONSTRAINT "userpreference_user_key_name_key" UNIQUE ("user_key", "name")
);
CREATE TABLE IF NOT EXISTS "adminsessionrevocation" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "sid" TEXT NOT NULL,
    "until" INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS "order" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "total" INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS "ticket" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "author_id" INTEGER NOT NULL,
    CONSTRAINT "ticket_author_id_fkey" FOREIGN KEY ("author_id") REFERENCES "user" ("id")
);
CREATE TABLE IF NOT EXISTS "user_permissions" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "user_id" INTEGER NOT NULL,
    "permission_id" INTEGER NOT NULL,
    CONSTRAINT "user_permissions_user_id_permission_id_key" UNIQUE ("user_id", "permission_id"),
    CONSTRAINT "user_permissions_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "user" ("id") ON DELETE CASCADE,
    CONSTRAINT "user_permissions_permission_id_fkey" FOREIGN KEY ("permission_id") REFERENCES "permission" ("id") ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS "user_roles" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "user_id" INTEGER NOT NULL,
    "role_id" INTEGER NOT NULL,
    CONSTRAINT "user_roles_user_id_role_id_key" UNIQUE ("user_id", "role_id"),
    CONSTRAINT "user_roles_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "user" ("id") ON DELETE CASCADE,
    CONSTRAINT "user_roles_role_id_fkey" FOREIGN KEY ("role_id") REFERENCES "role" ("id") ON DELETE CASCADE
);
CREATE INDEX "adminlogentry_resource_record_key_idx" ON "adminlogentry" ("resource", "record_key");
CREATE INDEX "adminlogentry_user_key_at_idx" ON "adminlogentry" ("user_key", "at");
CREATE INDEX "adminsessionrevocation_sid_idx" ON "adminsessionrevocation" ("sid");
INSERT INTO monorm_migrations (name, checksum, ops_done, ops_total) VALUES ('0001_initial', 'e829bbaf52435d8aba94fa8d574ef9dee951eeb0dc3aec7826c738330a5668fb', 14, 14);
