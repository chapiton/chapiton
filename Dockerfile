# Everything is compiled by the processor of this machine for the one of the image: nothing is emulated.
FROM --platform=$BUILDPLATFORM node:24-trixie-slim@sha256:fc3d17e5f2086c620cceb5410af6a7b1e44e6e3079865fbd991101784c896fe6 AS web
WORKDIR /src/web
RUN npm install --global pnpm@10.34.5
COPY web/package.json web/pnpm-lock.yaml web/.npmrc ./
RUN pnpm install --frozen-lockfile
COPY web .
RUN pnpm build

FROM --platform=$BUILDPLATFORM rust:1.100.1-slim-trixie@sha256:bdf548b9314415469f081d13981d641e7720fb716ca288af2006993cdf8fd819 AS rust
FROM rust AS rust-amd64
ENV MACHINE=x86_64
FROM rust AS rust-arm64
ENV MACHINE=aarch64

FROM rust-$TARGETARCH AS server
ARG TARGETARCH
# With musl the server keeps 3 MiB less than with glibc, and the image holds nothing but one file.
ENV CARGO_BUILD_TARGET=$MACHINE-unknown-linux-musl RUSTFLAGS="-C linker=rust-lld" \
    TARGET_CC=clang TARGET_AR=llvm-ar \
    TARGET_CFLAGS="--target=$MACHINE-linux-musl -nostdlibinc -isystem /usr/include/$MACHINE-linux-musl"
RUN dpkg --add-architecture $TARGETARCH && apt-get update \
    && apt-get install --yes --no-install-recommends clang llvm musl-dev:$TARGETARCH \
    && rustup target add $CARGO_BUILD_TARGET
WORKDIR /src
# The dependencies first, for an empty program: a change in the code does not compile them again.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
RUN grep "\"$RUST_VERSION\"" rust-toolchain.toml \
    || (echo "Rust $RUST_VERSION is not the version of rust-toolchain.toml" && false)
COPY server/Cargo.toml server/
COPY bench/Cargo.toml bench/
RUN mkdir server/src bench/src && touch server/src/lib.rs \
    && echo "fn main() {}" | tee server/src/main.rs > bench/src/main.rs \
    && cargo build --release --locked --package chapiton
COPY server server
COPY --from=web /src/web/build web/build
RUN touch server/src/lib.rs server/src/main.rs && cargo build --release --locked --package chapiton \
    && mkdir --parents /image/data && cp target/$CARGO_BUILD_TARGET/release/chapiton /image/

# No shell, no libraries: the certificates of the web, and a user that is not root.
FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5
COPY --from=server /image/chapiton /
# A new volume gets the rights of this folder: any user of the compose file can write in it.
COPY --from=server --chmod=777 /image/data /data
# SQLite writes its large sorts there: a container that is read-only has no other place.
ENV CHAPITON_DATA=/data CHAPITON_BOOKS=/books CHAPITON_LISTEN=0.0.0.0:7733 SQLITE_TMPDIR=/data
EXPOSE 7733
VOLUME /data
# For "restore backups/NAME". The folder of the base image is closed to most users.
WORKDIR /data
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --start-interval=1s CMD ["/chapiton", "healthcheck"]
ENTRYPOINT ["/chapiton"]
