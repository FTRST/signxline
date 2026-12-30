#!/usr/local/bin/ruby
require "bundler/setup"
require "docusign_esign"
require "uri"
require "openssl"
require "base64"

SDK = DocuSign_eSign

def check(ok)
  raise "Unexpected SDK answer" unless ok
end

def step(name, **data)
  puts JSON.generate(data.merge(step: name))
  STDOUT.flush
  check(STDIN.gets == "ok\n")
end

input = JSON.parse(ARGV.fetch(0), symbolize_names: true)
app = JSON.parse(File.read("/trust/app.json"), symbolize_names: true)
base = URI(input.fetch(:basePath))
config = SDK::Configuration.new
config.logger = Logger.new(STDERR)
config.host = base.host
config.base_path = base.path
config.ssl_ca_cert = "/trust/ca.crt"
client = SDK::ApiClient.new(config)
client.set_oauth_base_path(input.fetch(:oauth))
grant = client.request_jwt_user_token(app[:integrationKey], app[:user], "/trust/app.key", 3600, %w[signature impersonation])
info = client.get_user_info(grant.access_token)
account = info.accounts.first.account_id
check(account == app[:account] && info.sub == app[:user])
step("account", account: account)

api = SDK::EnvelopesApi.new(client)
draft = SDK::EnvelopeDefinition.new.build_from_hash(input.fetch(:draft))
id = api.create_envelope(account, draft).envelope_id
check(id && !id.empty?)
step("draft", envelopeId: id)
update = api.update(account, id, SDK::Envelope.new(status: "sent"))
check(update.envelope_id == id)
step("sent")

check(api.get_envelope(account, id).status == "sent")
options = SDK::ListRecipientsOptions.new
options.include_tabs = "true"
people = api.list_recipients(account, id, options)
signer = people.signers.first
check(signer.email == input[:signer][:email])
check(signer.tabs.sign_here_tabs.size == 1)
check(signer.tabs.text_tabs.first.tab_label == "city")
check(people.carbon_copies.first.email == input[:copy][:email])
check(api.list_documents(account, id).envelope_documents.first.document_id == "1")
check(api.list_custom_fields(account, id).text_custom_fields.first.value == "123")
form = api.get_form_data(account, id)
check(form.envelope_id == id)
check(form.form_data.any? { |field| field.name == "city" && field.value == "London" })
list = SDK::ListStatusChangesOptions.new
list.from_date = input.fetch(:from)
check(api.list_status_changes(account, list).envelopes.any? { |item| item.envelope_id == id })
step("read")

file = api.get_document(account, "combined", id)
bytes = File.binread(file.path)
check(bytes.start_with?("%PDF-"))
step("pdf", pdf: Base64.strict_encode64(bytes))

templates = SDK::TemplatesApi.new(client)
template = SDK::EnvelopeTemplate.new.build_from_hash(input.fetch(:template))
template_id = templates.create_template(account, template).template_id
check(template_id && !template_id.empty?)
role = SDK::TemplateRole.new.build_from_hash(input.fetch(:role))
definition = SDK::EnvelopeDefinition.new(templateId: template_id, templateRoles: [role], status: "sent")
from_role = api.create_envelope(account, definition).envelope_id
check(from_role && !from_role.empty?)
step("template", templateId: template_id, envelopeId: from_role)

html = SDK::EnvelopeDefinition.new.build_from_hash(input.fetch(:html))
embedded = api.create_envelope(account, html).envelope_id
check(embedded && !embedded.empty?)
view = SDK::RecipientViewRequest.new.build_from_hash(input.fetch(:view))
url = api.create_recipient_view(account, embedded, view).url
check(url && !url.empty?)
step("html", envelopeId: embedded, url: url)

begin
  api.get_envelope(account, input.fetch(:missing))
  raise "Unknown envelope accepted"
rescue SDK::ApiError => error
  check(error.code == 400 && JSON.parse(error.response_body)["errorCode"] == "ENVELOPE_DOES_NOT_EXIST")
end
step("missing")

folders = SDK::FoldersApi.new(client)
{ "recyclebin" => "deleted", "sentitems" => "restored" }.each do |folder, name|
  request = SDK::FoldersRequest.new(envelopeIds: [id])
  check(folders.move_envelopes(account, folder, request).envelopes.first.envelope_id == id)
  step(name)
end
puts JSON.generate(done: true)
