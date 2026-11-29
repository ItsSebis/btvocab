# Static website image: nginx serving the prebuilt site (built on the workstation, not on the ZimaBoard).
FROM nginx:1.29-alpine
LABEL org.opencontainers.image.source="https://github.com/ItsSebis/btvocab" \
      org.opencontainers.image.description="btvocab — Wortschatz im Bundestag (static analytics site)"
COPY deploy/nginx.conf /etc/nginx/conf.d/default.conf
COPY build/site/ /usr/share/nginx/html/
HEALTHCHECK --interval=60s --timeout=3s CMD wget -qO- http://127.0.0.1/healthz || exit 1
