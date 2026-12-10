# Build the pinned upstream server. Install the resulting binary on the host;
# do not run one container per user or expose the Docker socket to the panel.
FROM golang:1.25.5-bookworm@sha256:d9132cce84391efab786495288756d60e1da215b1f94e87860aeefc3d4c45b6d AS build
ARG MASTERDNSVPN_COMMIT=7198b45b86c7def2e226e41bcca3eca8ca2ea502
WORKDIR /src
RUN git clone --filter=blob:none https://github.com/masterking32/MasterDnsVPN.git . \
    && git checkout --detach "$MASTERDNSVPN_COMMIT" \
    && test "$(git rev-parse HEAD)" = "$MASTERDNSVPN_COMMIT" \
    && CGO_ENABLED=0 go build -buildvcs=false -trimpath -ldflags="-s -w -buildid=" -o /out/masterdnsvpn-server ./cmd/server

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
COPY --from=build /out/masterdnsvpn-server /opt/mezd/masterdnsvpn/masterdnsvpn-server
ENTRYPOINT ["/opt/mezd/masterdnsvpn/masterdnsvpn-server"]
