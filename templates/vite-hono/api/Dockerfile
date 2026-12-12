# Node service (Hono): install with npm, run on Alpine with only the node binary.
# Base images are pinned by digest; `docker build .` needs nothing else.
ARG NODE_IMAGE=node:24.24.0-alpine3.25@sha256:0b019592717d952c939500c73f855a8441f7b6d0b9ad4b4cdcaf086c7de477c4
ARG RUNTIME_IMAGE=alpine:3.25@sha256:69447917796609cfd4bc55d0e4989e311549510ca3c5ee4eb768e25dce5f78bc

FROM ${NODE_IMAGE} AS build
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY . .
# Build-time variables (oxarium.toml `build_env`) arrive as an optional secret file of
# KEY=VALUE lines, so they are not stored in an image layer.
RUN --mount=type=secret,id=oxarium_build_env,target=/run/oxarium/build.env \
    set -a; if [ -f /run/oxarium/build.env ]; then . /run/oxarium/build.env; fi; set +a; \
    npm run build --if-present && npm prune --omit=dev --no-audit --no-fund

FROM ${RUNTIME_IMAGE} AS runtime
COPY --from=build /usr/local/bin/node /usr/local/bin/node
COPY --from=build /usr/lib/libstdc++.so.6 /usr/lib/libgcc_s.so.1 /usr/lib/
RUN addgroup -S -g 10001 app && adduser -S -D -H -u 10001 -G app app
WORKDIR /app
ENV NODE_ENV=production PORT=8080 PATH=/app/node_modules/.bin:$PATH
COPY --from=build /app ./
# Start command (oxarium.toml `start`, else the package's start script). It must listen on $PORT.
ARG START="node src/index.js"
ENV OXARIUM_START=${START}
USER 10001:10001
EXPOSE 8080
# eval, so that $PORT and quotes in the start command mean what they say.
CMD ["sh", "-c", "eval \"exec $OXARIUM_START\""]
