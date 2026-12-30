#!/usr/local/bin/php
<?php
require '/sdk/vendor/autoload.php';

use DocuSign\eSign\Api\{EnvelopesApi, FoldersApi, TemplatesApi};
use DocuSign\eSign\Client\{ApiClient, ApiException};
use DocuSign\eSign\Model\{Envelope, EnvelopeDefinition, EnvelopeTemplate, FoldersRequest, RecipientViewRequest, TemplateRole};
use DocuSign\eSign\{Configuration, ObjectSerializer};

function check(bool $ok): void
{
    if (!$ok) {
        throw new RuntimeException('Unexpected SDK answer');
    }
}

function step(string $step, array $data = []): void
{
    echo json_encode(['step' => $step] + $data, JSON_THROW_ON_ERROR), "\n";
    fflush(STDOUT);
    check(fgets(STDIN) === "ok\n");
}

$input = json_decode($argv[1], false, 512, JSON_THROW_ON_ERROR);
$app = json_decode(file_get_contents('/trust/app.json'), false, 512, JSON_THROW_ON_ERROR);
$config = new Configuration();
$config->setHost($input->basePath);
$client = new ApiClient($config);
$client->getOAuth()->setOAuthBasePath($input->oauth);
[$grant] = $client->requestJWTUserToken(
    $app->integrationKey, $app->user, file_get_contents('/trust/app.key'), ['signature', 'impersonation']
);
$token = $grant->getAccessToken();
[$info] = $client->getUserInfo($token);
$account = $info->getAccounts()[0]->getAccountId();
check($account === $app->account && $info->getSub() === $app->user);
$config->addDefaultHeader('Authorization', 'Bearer ' . $token);
step('account', compact('account'));

$api = new EnvelopesApi($client);
$draft = ObjectSerializer::deserialize($input->draft, EnvelopeDefinition::class);
$id = $api->createEnvelope($account, $draft)->getEnvelopeId();
check(!empty($id));
step('draft', ['envelopeId' => $id]);
$update = $api->update($account, $id, new Envelope(['status' => 'sent']));
check($update->getEnvelopeId() === $id);
step('sent');

check($api->getEnvelope($account, $id)->getStatus() === 'sent');
$options = new EnvelopesApi\ListRecipientsOptions();
$options->setIncludeTabs('true');
$people = $api->listRecipients($account, $id, $options);
$signer = $people->getSigners()[0];
check($signer->getEmail() === $input->signer->email);
check(count($signer->getTabs()->getSignHereTabs()) === 1);
check($signer->getTabs()->getTextTabs()[0]->getTabLabel() === 'city');
check($people->getCarbonCopies()[0]->getEmail() === $input->copy->email);
check($api->listDocuments($account, $id)->getEnvelopeDocuments()[0]->getDocumentId() === '1');
check($api->listCustomFields($account, $id)->getTextCustomFields()[0]->getValue() === '123');
$form = $api->getFormData($account, $id);
check($form->getEnvelopeId() === $id);
check(array_any($form->getFormData(), fn($field) => $field->getName() === 'city' && $field->getValue() === 'London'));
$list = new EnvelopesApi\ListStatusChangesOptions();
$list->setFromDate($input->from);
$items = $api->listStatusChanges($account, $list)->getEnvelopes();
check(array_any($items, fn($item) => $item->getEnvelopeId() === $id));
step('read');

$file = $api->getDocument($account, 'combined', $id);
$bytes = file_get_contents($file->getPathname());
check(str_starts_with($bytes, '%PDF-'));
step('pdf', ['pdf' => base64_encode($bytes)]);

$templates = new TemplatesApi($client);
$template = ObjectSerializer::deserialize($input->template, EnvelopeTemplate::class);
$templateId = $templates->createTemplate($account, $template)->getTemplateId();
check(!empty($templateId));
$definition = new EnvelopeDefinition([
    'template_id' => $templateId, 'status' => 'sent',
    'template_roles' => [ObjectSerializer::deserialize($input->role, TemplateRole::class)],
]);
$envelopeId = $api->createEnvelope($account, $definition)->getEnvelopeId();
check(!empty($envelopeId));
step('template', compact('templateId', 'envelopeId'));

$html = ObjectSerializer::deserialize($input->html, EnvelopeDefinition::class);
$envelopeId = $api->createEnvelope($account, $html)->getEnvelopeId();
check(!empty($envelopeId));
$view = ObjectSerializer::deserialize($input->view, RecipientViewRequest::class);
$url = $api->createRecipientView($account, $envelopeId, $view)->getUrl();
check(!empty($url));
step('html', compact('envelopeId', 'url'));

try {
    $api->getEnvelope($account, $input->missing);
    throw new RuntimeException('Unknown envelope accepted');
} catch (ApiException $error) {
    check($error->getCode() === 400 && $error->getResponseBody()->errorCode === 'ENVELOPE_DOES_NOT_EXIST');
}
step('missing');

$folders = new FoldersApi($client);
foreach (['recyclebin' => 'deleted', 'sentitems' => 'restored'] as $folder => $step) {
    $request = new FoldersRequest(['envelope_ids' => [$id]]);
    $moved = $folders->moveEnvelopes($account, $folder, $request);
    check($moved->getEnvelopes()[0]->getEnvelopeId() === $id);
    step($step);
}
echo '{"done":true}', "\n";
