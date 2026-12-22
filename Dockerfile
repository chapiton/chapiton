FROM node:24-trixie-slim AS web
WORKDIR /src/web
RUN npm install --global pnpm@10.34.5
COPY web/package.json web/pnpm-lock.yaml web/.npmrc ./
RUN pnpm install --frozen-lockfile
COPY web .
RUN pnpm build

FROM rust:1.98.1-slim-trixie AS server
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY server server
COPY bench bench
COPY --from=web /src/web/build web/build
RUN cargo build --release --locked --workspace && mkdir /data

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=server /src/target/release/chapiton /chapiton
COPY --from=server --chown=nonroot:nonroot /data /data
ENV CHAPITON_DATA=/data CHAPITON_LISTEN=0.0.0.0:7733
EXPOSE 7733
VOLUME /data
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --start-interval=1s CMD ["/chapiton", "healthcheck"]
ENTRYPOINT ["/chapiton"]
