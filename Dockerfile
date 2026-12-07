FROM rust:1.94-alpine@sha256:77237dd363a0b127bb5ef532c2d64c0deb380b738e43a9c4bdac73398d6d0a08 AS build
WORKDIR /build
RUN apk add --no-cache musl-dev
COPY Cargo.toml Cargo.lock ./
RUN cargo fetch --locked
COPY src/ src/
ARG REVISION=development
ENV VPSCOPE_REVISION=$REVISION
RUN cargo test --offline --locked && cargo build --release --offline --locked

FROM alpine:3.23@sha256:469c9ea410b9215eaee7976ba6c0639039b444be8e5d638f7abbada189971eb2
RUN apk add --no-cache curl ca-certificates
COPY --from=build /build/target/release/vpscope /usr/local/bin/vpscope
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/vpscope"]
CMD ["bot"]
