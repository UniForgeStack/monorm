-- The 0.1.5 release made this database: schema.prisma with the imports of the auth and admin apps (prefixed), makemigrations and migrate.
-- The dump is the schema and the one monorm_migrations row, as 0.1.5 wrote them.
CREATE TABLE monorm_migrations (name text PRIMARY KEY, checksum text NOT NULL, applied_at text NOT NULL DEFAULT CURRENT_TIMESTAMP, baseline integer NOT NULL DEFAULT 0, ops_done integer NOT NULL DEFAULT 0, ops_total integer NOT NULL DEFAULT 0, started integer);
CREATE TABLE IF NOT EXISTS "auth_user" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "username" TEXT NOT NULL,
    "email" TEXT NOT NULL,
    "password" TEXT NOT NULL,
    "is_active" INTEGER NOT NULL DEFAULT (true),
    "is_superuser" INTEGER NOT NULL DEFAULT (false),
    "last_login" TEXT,
    "date_joined" TEXT NOT NULL DEFAULT (CURRENT_TIMESTAMP),
    CONSTRAINT "auth_user_username_key" UNIQUE ("username")
);
CREATE TABLE IF NOT EXISTS "auth_role" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "name" TEXT NOT NULL,
    CONSTRAINT "auth_role_name_key" UNIQUE ("name")
);
CREATE TABLE IF NOT EXISTS "auth_permission" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "label" TEXT NOT NULL,
    "codename" TEXT NOT NULL,
    "name" TEXT NOT NULL,
    CONSTRAINT "auth_permission_label_codename_key" UNIQUE ("label", "codename")
);
CREATE TABLE IF NOT EXISTS "auth_rolepermission" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "role_id" INTEGER NOT NULL,
    "permission_id" INTEGER NOT NULL,
    CONSTRAINT "auth_rolepermission_role_id_permission_id_key" UNIQUE ("role_id", "permission_id"),
    CONSTRAINT "auth_rolepermission_role_id_fkey" FOREIGN KEY ("role_id") REFERENCES "auth_role" ("id") ON DELETE CASCADE,
    CONSTRAINT "auth_rolepermission_permission_id_fkey" FOREIGN KEY ("permission_id") REFERENCES "auth_permission" ("id") ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS "admin_adminlogentry" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "at" TEXT NOT NULL DEFAULT (CURRENT_TIMESTAMP),
    "user_key" TEXT NOT NULL,
    "action" TEXT NOT NULL,
    "resource" TEXT NOT NULL,
    "record_key" TEXT NOT NULL,
    "record_label" TEXT NOT NULL,
    "changes" TEXT
);
CREATE TABLE IF NOT EXISTS "admin_userpreference" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "user_key" TEXT NOT NULL,
    "name" TEXT NOT NULL,
    "value" TEXT NOT NULL,
    CONSTRAINT "admin_userpreference_user_key_name_key" UNIQUE ("user_key", "name")
);
CREATE TABLE IF NOT EXISTS "admin_adminsessionrevocation" (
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
    CONSTRAINT "ticket_author_id_fkey" FOREIGN KEY ("author_id") REFERENCES "auth_user" ("id")
);
CREATE TABLE IF NOT EXISTS "auth_user_permissions" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "user_id" INTEGER NOT NULL,
    "permission_id" INTEGER NOT NULL,
    CONSTRAINT "auth_user_permissions_user_id_permission_id_key" UNIQUE ("user_id", "permission_id"),
    CONSTRAINT "auth_user_permissions_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "auth_user" ("id") ON DELETE CASCADE,
    CONSTRAINT "auth_user_permissions_permission_id_fkey" FOREIGN KEY ("permission_id") REFERENCES "auth_permission" ("id") ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS "auth_user_roles" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "user_id" INTEGER NOT NULL,
    "role_id" INTEGER NOT NULL,
    CONSTRAINT "auth_user_roles_user_id_role_id_key" UNIQUE ("user_id", "role_id"),
    CONSTRAINT "auth_user_roles_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "auth_user" ("id") ON DELETE CASCADE,
    CONSTRAINT "auth_user_roles_role_id_fkey" FOREIGN KEY ("role_id") REFERENCES "auth_role" ("id") ON DELETE CASCADE
);
CREATE INDEX "admin_adminlogentry_resource_record_key_idx" ON "admin_adminlogentry" ("resource", "record_key");
CREATE INDEX "admin_adminlogentry_user_key_at_idx" ON "admin_adminlogentry" ("user_key", "at");
CREATE INDEX "admin_adminsessionrevocation_sid_idx" ON "admin_adminsessionrevocation" ("sid");
INSERT INTO monorm_migrations (name, checksum, ops_done, ops_total) VALUES ('0001_initial', 'e2a24e64616f8a63d8785543f6ba50cca0cda258c926c62d5a50231deabebccd', 14, 14);
