require "rails"
require "action_controller/railtie"
require "securerandom"

class Site < Rails::Application
  config.api_only = true
  config.eager_load = false
  config.secret_key_base = SecureRandom.hex(32)
  config.hosts = ["rails.apps.test"]
  config.logger = Logger.new($stderr)
end

class PagesController < ActionController::API
  def index
    render plain: "rails\n"
  end

  def health
    head :no_content
  end

  def echo
    response.headers["X-Site"] = "rails"
    response.headers["X-Site-Host"] = request.headers["HTTP_HOST"]
    response.headers["X-Site-Scheme"] = request.scheme
    response.headers["X-Site-Client"] = request.remote_ip
    response.headers["X-Site-Query"] = request.query_string
    render body: request.raw_post, content_type: "application/octet-stream", status: :created
  end
end

Site.initialize!
Site.routes.draw do
  get "/" => "pages#index"
  get "/healthz" => "pages#health"
  post "/echo" => "pages#echo"
end
run Site
