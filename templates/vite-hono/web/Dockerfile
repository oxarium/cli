# Vite (static output): build with Node, serve the files with busybox httpd.
# Base images are pinned by digest; `docker build .` needs nothing else.
ARG NODE_IMAGE=node:24.24.0-alpine3.25@sha256:0b019592717d952c939500c73f855a8441f7b6d0b9ad4b4cdcaf086c7de477c4
ARG RUNTIME_IMAGE=busybox:1.37-musl@sha256:f6a95d611e0a8780fabdb2aec43e31275b2720dfefa3e41b16835bfc42454478

FROM ${NODE_IMAGE} AS build
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY . .
# Directory the build writes (oxarium.toml `output`).
ARG OUTPUT=dist
# Build-time variables (oxarium.toml `build_env`) arrive as an optional secret file of
# KEY=VALUE lines, so they are not stored in an image layer.
RUN --mount=type=secret,id=oxarium_build_env,target=/run/oxarium/build.env \
    set -a; if [ -f /run/oxarium/build.env ]; then . /run/oxarium/build.env; fi; set +a; \
    npm run build && cp -R "${OUTPUT}" /out

FROM ${RUNTIME_IMAGE} AS runtime
COPY --from=build /out /www
ENV PORT=8080
# nobody: the files are read-only for the server.
USER 65534:65534
EXPOSE 8080
CMD ["sh", "-c", "exec httpd -f -p \"${PORT}\" -h /www"]
