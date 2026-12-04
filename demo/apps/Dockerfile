FROM mcr.microsoft.com/dotnet/sdk:10.0-noble@sha256:cf3f65c82e25016f002204a1940137934f5a368b4fa7084b6b744b08a4832eff AS dotnet-build
WORKDIR /src
COPY dotnet/Site.csproj dotnet/Program.cs ./
RUN dotnet publish --nologo -c Release -o /out

FROM mcr.microsoft.com/dotnet/aspnet:10.0-noble@sha256:446dbac5f41166b69462c29c109999b5bfc893993c4fe112cfe4a25e953272c5 AS dotnet
WORKDIR /app
COPY --from=dotnet-build /out/ ./
COPY dotnet/start ./

FROM python:3.13-slim-bookworm@sha256:f0fa218d5b06f9b9235024fa061cde2cb141f726de52134471053d2d9b5324a3 AS django
WORKDIR /app
COPY django/requirements.txt ./
RUN pip install --no-cache-dir --disable-pip-version-check -r requirements.txt
COPY django/app.py django/start ./

FROM ruby:3.4-bookworm@sha256:9d047dfbfd4d94305e66bcb5317d58af0ac6b8b77f892d497c728e45c0e0afba AS rails-build
WORKDIR /app
COPY rails/Gemfile rails/Gemfile.lock ./
RUN BUNDLE_FROZEN=true bundle install --jobs 3

FROM ruby:3.4-slim-bookworm@sha256:b9ca1b2b1f19a50b4f496c5c3af813151dd03a19ee053c157c4ee569c1e581bb AS rails
WORKDIR /app
COPY --from=rails-build /usr/local/bundle/ /usr/local/bundle/
COPY rails/ ./

FROM node:24-bookworm-slim@sha256:f3690d9da7fcdea20facb2f14f08cbd0f6e442164d8b4bae44f11e850597b48f AS node
WORKDIR /app
COPY node/package*.json ./
RUN npm ci --omit=dev --ignore-scripts --no-audit --no-fund
COPY node/server.cjs node/start ./

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS go
WORKDIR /app
COPY go-site /app/start

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS rust
WORKDIR /app
COPY axum-site /app/start
