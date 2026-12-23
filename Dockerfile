# syntax=docker/dockerfile:1
# Images figées par empreinte : une étiquette peut changer de contenu. Pour les mettre à jour :
# `docker buildx imagetools inspect <image>:<étiquette>`, puis recopier « Digest » ici.

# ---------- Azgaar (E9) : version figée, compilée pour être servie isolée sous /azgaar/ ----------
FROM node:22-bookworm-slim@sha256:c88745c2d38bc82ba20d2bdfdb18423b1d2b8968dbcfc6dbae140044ed14b31e AS azgaar

RUN apt-get update \
    && apt-get install -y --no-install-recommends git ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /azgaar
COPY web/azgaar/ ./tools/
RUN AZGAAR_WORK=/azgaar/src ./tools/build.sh /azgaar/out

# ---------- Front de l'activité Discord (D1 : même image que le bot) ----------
FROM node:22-bookworm-slim@sha256:c88745c2d38bc82ba20d2bdfdb18423b1d2b8968dbcfc6dbae140044ed14b31e AS web

WORKDIR /web
# Dépendances seules : couche mise en cache tant que le lockfile ne change pas.
COPY web/activity/package.json web/activity/package-lock.json ./
# Aucun script d'installation de dépendance n'est exécuté.
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY web/activity/ ./
# Copié dans le build par Vite (public/) : servi sous /azgaar/ avec sa CSP `sandbox`.
COPY --from=azgaar /azgaar/out ./public/azgaar
# Identifiant PUBLIC de l'application (pas un secret) : il est intégré au JavaScript servi.
ARG VITE_DISCORD_CLIENT_ID=""
ENV VITE_DISCORD_CLIENT_ID=$VITE_DISCORD_CLIENT_ID
RUN npm test && npm run build

# ---------- Build du bot ----------
FROM rust:1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS build

WORKDIR /app

# 1) Dépendances seules (couche mise en cache tant que Cargo.toml / Cargo.lock ne changent pas)
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src

# 2) Code de l'application
COPY src src
RUN touch src/main.rs && cargo build --release --locked

# ---------- Outils MongoDB (mongodump, pour les sauvegardes : docs/activity/BACKUP_SPEC.md) ----------
# Paquet officiel téléchargé depuis le dépôt apt signé de MongoDB : la clé est vérifiée par son
# empreinte, apt vérifie la signature du dépôt et la somme du paquet. Version figée.
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS mongotools

ARG MONGO_TOOLS_VERSION=100.16.0
ARG MONGO_KEY_FINGERPRINT=4B0752C1BCA238C0B4EE14DC41DE058A4E7DCA05
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl gnupg \
    && curl -fsSL https://pgp.mongodb.com/server-8.0.asc -o /tmp/mongodb.asc \
    && gpg --show-keys --with-colons /tmp/mongodb.asc | grep -q "^fpr:::::::::${MONGO_KEY_FINGERPRINT}:" \
    && gpg --dearmor -o /usr/share/keyrings/mongodb-server-8.0.gpg /tmp/mongodb.asc \
    && echo "deb [signed-by=/usr/share/keyrings/mongodb-server-8.0.gpg] https://repo.mongodb.org/apt/debian bookworm/mongodb-org/8.0 main" \
        > /etc/apt/sources.list.d/mongodb-org-8.0.list \
    && apt-get update \
    && mkdir /debs && cd /debs \
    && apt-get download "mongodb-database-tools=${MONGO_TOOLS_VERSION}"

# ---------- Runtime ----------
# Même base Debian que l'image de build (même glibc), sans toolchain Rust.
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

# Certificats racine : nécessaires pour les connexions TLS sortantes (Discord, MongoDB distant).
# mongodump / mongorestore : sauvegardes à chaud (paquet vérifié dans l'étape `mongotools` ; ses
# dépendances viennent des dépôts Debian).
COPY --from=mongotools /debs /tmp/debs
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates /tmp/debs/mongodb-database-tools_*.deb \
    && rm -rf /var/lib/apt/lists/* /tmp/debs

WORKDIR /app
COPY --from=build /app/target/release/RpBot_reborn ./RpBot_reborn
COPY translations translations
# Front statique, servi par le bot sur ACTIVITY_BIND quand ACTIVITY_ENABLED=true.
COPY --from=web /web/dist web/activity/dist
# Point de montage des sauvegardes (volume `backups` du compose) : un volume nommé neuf reprend
# ces droits, seul l'utilisateur du bot peut y lire et écrire.
RUN mkdir -m 0700 /backups && chown 65534:65534 /backups

# Aucun secret dans l'image : DISCORD_TOKEN et MONGODB_* sont fournis à l'exécution
# (variables d'environnement, voir docker-compose.yml).
USER 65534:65534
ENTRYPOINT ["./RpBot_reborn"]
