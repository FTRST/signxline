// Calls one of DocuSign's Node examples, as its own page would:
//
//   driver <scenario> <json>
//
// The JSON has `account`, `basePath`, `token`, `signer`, `copy` and `returnUrl`,
// and what the scenario needs of `envelopeId`, `folderName`, `accessCode`,
// `documentId` and `documents`, the list that the page before has kept.
// The last line it prints is `{"envelopeId", "url", "data"}`, without what the
// example didn't give, or `{"error"}`. The examples print lines of their own
// before it.

'use strict';

const { once } = require('events');
const path = require('path');

const example = (name) => require(`/source/lib/eSignature/examples/${name}`);
const demo = (name) => path.join('/source/demo_documents', name);
const DOCX = demo('World_Wide_Corp_Battle_Plan_Trafalgar.docx');
const PDF = demo('World_Wide_Corp_lorem.pdf');

const made = ({ envelopeId, redirectUrl }) => ({ envelopeId, url: redirectUrl });
const read = async (data) => ({ data: await data });

// What the pages take from the person's session, then from the form.
function argsOf({ token, basePath, account, envelopeId, signer, copy, returnUrl }) {
  return {
    session: { accessToken: token, basePath, accountId: account, envelopeId },
    signer: { signerEmail: signer.email, signerName: signer.name },
    copy: { ccEmail: copy.email, ccName: copy.name },
    embedded: { signerClientId: 1000, dsReturnUrl: returnUrl },
    pingUrl: new URL('/', returnUrl).href,
  };
}

function pair({ signer, second }) {
  return {
    signer1Name: signer.name, signer1Email: signer.email, signer2Name: second.name, signer2Email: second.email,
    docFile: demo("Welcome.txt"), status: "sent",
  };
}

function delivery({ session, signer, copy }, { phoneNumber, ccPhoneNumber }, both) {
  const envelopeArgs = {
    signerName: signer.signerName, ccName: copy.ccName, countryCode: '1', phoneNumber,
    ccCountryCode: '1', ccPhoneNumber, deliveryMethod: 'SMS', status: 'sent', doc2File: DOCX, doc3File: PDF,
  };
  if (both) Object.assign(envelopeArgs, signer, copy);
  return { ...session, envelopeArgs };
}

const SCENARIOS = {
  37: async ({ session, signer }, { phoneNumber }) =>
    made(await example('phoneAuthentication').phoneAuthentication({
      ...session, envelopeArgs: { ...signer, countryCode: '1', phoneNumber, docFile: PDF },
    })),
  38: async (args, page) => made(await example('smsDelivery').smsDelivery(delivery(args, page, false))),
  39: async (args, page) => made(await example('multipleDelivery').sendByMultipleChannels(delivery(args, page, true))),
  34: ({ session }, { brandName, defaultBrandLanguage }) =>
    read(example('createBrand').createBrand({ ...session, brandName, defaultBrandLanguage })),
  35: async ({ session, signer }, { brandId }) =>
    made(await example('applyBrandToEnvelope').applyBrandToEnvelope({
      ...session, envelopeArgs: { ...signer, brandId, status: 'sent', doc2File: DOCX, doc3File: PDF },
    })),
  36: async ({ session }, { signer, copy, brandId, templateId }) =>
    made(await example('applyBrandToTemplate').applyBrandToTemplate({
      ...session, brandId, templateId, templateRoles: [{ ...signer, roleName: 'signer' }, { ...copy, roleName: 'cc' }],
    })),
  groups: async ({ session: { basePath, accessToken, accountId } }, { users, document }) => {
    const { ApiClient, SigningGroupsApi, EnvelopesApi } = require('docusign-esign');
    const client = new ApiClient();
    client.setBasePath(basePath);
    client.addDefaultHeader('Authorization', `Bearer ${accessToken}`);
    const { groups } = await new SigningGroupsApi(client).createList(accountId, {
      signingGroupInformation: { groups: [{ groupName: 'Conformance group', users }] },
    });
    const signingGroupId = groups[0].signingGroupId;
    if (!signingGroupId) throw new Error('missing signing group ID');
    const tabs = { signHereTabs: [{ anchorString: 'Sign here', documentId: '1', anchorYOffset: '25' }] };
    const { envelopeId } = await new EnvelopesApi(client).createEnvelope(accountId, {
      envelopeDefinition: {
        emailSubject: 'Group signature', documents: [document], status: 'sent',
        recipients: { signers: [{ recipientId: '1', signingGroupId, tabs }] },
      },
    });
    return { envelopeId, data: { signingGroupId } };
  },
  29: ({ session }) => read(example('createTemplate').createTemplate({
    ...session, templateName: 'Example Signer and CC template v2', docFile: demo('World_Wide_Corp_fields.pdf'),
  })),
  30: async ({ session, signer, copy }, { templateId }) =>
    made(await example('useTemplate').sendEnvelopeFromTemplate({
      ...session, envelopeArgs: { ...signer, ...copy, templateId },
    })),
  31: async ({ session, signer, copy, embedded, pingUrl }, { templateId }) =>
    made(await example('addDocToTemplate').addDocToTemplate({
      ...session, envelopeArgs: { ...signer, ...copy, ...embedded, templateId,
        item: 'Avocados', quantity: '20', dsPingUrl: pingUrl },
    })),
  32: async ({ session, signer, copy, embedded }, { templateId }) =>
    made(await example('setTemplateTabValues').setTemplateTabValues({
      ...session, envelopeArgs: { ...signer, ...copy, ...embedded, templateId },
    })),
  33: async ({ session, signer, copy, embedded, pingUrl }) => {
    try {
      return made(await example('responsiveSigning').sendEnvelope({
        ...session, envelopeArgs: { ...signer, ...copy, ...embedded, status: 'sent',
          docFile: demo('order_form.html'), dsPingUrl: pingUrl },
      }));
    } catch (error) {
      const { data, body } = error.response ?? {};
      if (!(data ?? body)?.errorCode) throw error;
      return { data: data ?? body };
    }
  },
  24: ({ session }, { profileName }) => read(example('createPermission').createPermission({ ...session, profileName })),
  25: ({ session }, { profileId, groupId }) => read(example('permissionSetUserGroup').setPermission({
    ...session, permissionProfileId: profileId, userGroupId: groupId,
  })),
  26: ({ session }, { profileId, profileName }) => read(example('permissionChangeSingleSetting').updatePermissionProfile({
    ...session, selectedId: profileId, profileName,
  })),
  27: async ({ session }, { profileId }) => {
    await example('deletePermission').deletePermission({ ...session, profileId });
    return { data: {} };
  },
  28: async ({ session }, { step, email, userName, accessCode, userId, agentUserId }) => {
    const shared = example('sharedAccess');
    if (step === 'invite') return read(shared.createAgent({ ...session, email, userName, activation: accessCode }));
    if (step === 'list') return read(shared.getEnvelopes({ ...session, userId }));
    try {
      await shared.createAuthorization({ ...session, userId, agentUserId });
      return { data: {} };
    } catch (error) {
      const { status, body, data } = error.response ?? {};
      const errorCode = (body ?? data)?.errorCode;
      if (errorCode !== 'USER_NOT_FOUND') throw error;
      return { data: { status, errorCode } };
    }
  },
  22: async ({ session, signer, copy }, { startingView, returnUrl }) =>
    made(await example('embeddedSending').sendEnvelopeUsingEmbeddedSending({
      ...session, envelopeArgs: { ...signer, ...copy, startingView, dsReturnUrl: returnUrl, doc2File: DOCX, doc3File: PDF },
    })),
  23: async ({ session }, { startingView, returnUrl }) =>
    made(await example('embeddedConsole').createEmbeddedConsoleView({ ...session, startingView, dsReturnUrl: returnUrl })),
  // Not an example: signxline's own check of the SDK.
  settings: async ({ session: { basePath, accessToken, accountId } }, { signDateFormat }) => {
    const { AccountsApi, ApiClient } = require('docusign-esign');
    const client = new ApiClient();
    client.setBasePath(basePath);
    client.addDefaultHeader('Authorization', `Bearer ${accessToken}`);
    const accounts = new AccountsApi(client);
    const before = await accounts.listSettings(accountId);
    await accounts.updateSettings(accountId, { accountSettingsInformation: before });
    await accounts.updateSettings(accountId, { accountSettingsInformation: { signDateFormat } });
    return { data: { before, after: await accounts.listSettings(accountId) } };
  },
  14: ({ session }, { signer, copy, second, copy2 }) =>
    read(example('bulkSendEnvelope').bulkSendEnvelopes({
      ...session, docFile: PDF, list1: { signer, cc: copy }, list2: { signer: second, cc: copy2 },
    })),
  15: ({ session }, input) => example('pauseSignatureWorkflow').pauseSignatureWorkflow({
    ...session, envelopeArgs: pair(input),
  }),
  16: ({ session }) => example('unpauseSignatureWorkflow').unpauseSignatureWorkflow(session),
  17: ({ session }, input) => example('useConditionalRecipients').useConditionalRecipients({
    ...session, envelopeArgs: {
      ...pair(input), signer2aEmail: input.second.email, signer2aName: input.second.name,
      signer2bEmail: input.alternate.email, signer2bName: input.alternate.name,
    },
  }),
  18: ({ session, signer }, { date }) => example('scheduledSending').scheduleEnvelope({
    ...session, envelopeArgs: { ...signer, docPdf: PDF, resumeDate: date },
  }),
  19: ({ session }, input) => example('delayedRouting').SendEnvelopeWithDelayedRouting({
    ...session, envelopeArgs: { ...pair(input), docPdf: PDF, delay: '12' },
  }),
  20: async ({ session, embedded, pingUrl }, { signer, host }) =>
    made(await example('signingInPerson').sendEnvelopeForInPersonSigning({
      ...session, envelopeArgs: {
        ...embedded, dsPingUrl: pingUrl, docFile: PDF, signerName: signer.name,
        hostEmail: host.email, hostName: host.name,
      },
    })),
  21: ({ session, copy }, input) => example('setDocumentVisibility').sendEnvelope({
    ...session, envelopeArgs: { ...pair(input), ...copy, doc2File: DOCX, doc3File: PDF },
  }),
  1: async ({ session, signer, embedded, pingUrl }) =>
    made(await require('/source/embeddedSigning').sendEnvelopeForEmbeddedSigning({
      ...session, envelopeArgs: { ...signer, ...embedded, dsPingUrl: pingUrl, docFile: PDF },
    })),
  2: async ({ session, signer, copy }) =>
    made(await example('signingViaEmail').sendEnvelope({
      ...session, envelopeArgs: { ...signer, ...copy, status: 'sent', doc2File: DOCX, doc3File: PDF },
    })),
  3: async ({ session, signer, copy }) =>
    made(await example('sendBinaryDocs').sendBinaryDocs({
      ...session, envelopeArgs: { ...signer, ...copy }, doc2File: DOCX, doc3File: PDF,
    })),
  4: ({ session }) => read(example('listEnvelopes').listEnvelope(session)),
  5: ({ session }) => read(example('envelopeInfo').getEnvelope(session)),
  6: ({ session }) => read(example('envelopeRecipients').listRecipients(session)),
  7: ({ session }) => read(example('envelopeDocs').getDocuments(session)),
  8: async ({ session }, { documentId, documents }) => {
    const { mimetype, docName, fileBytes } = await example('envelopeGetDoc').getDocument({
      ...session, documentId, envelopeDocuments: { envelopeId: session.envelopeId, documents },
    });
    // A stream, which the page passes on.
    const parts = [];
    fileBytes.on('data', (part) => parts.push(part));
    await once(fileBytes, 'end');
    return { data: { mimetype, docName, base64: Buffer.concat(parts).toString('base64') } };
  },
  9: ({ session }) => read(example('envelopeTabData').getEnvelopeFormData(session)),
  10: async ({ session, signer, embedded }) =>
    made(await example('setTabValues').setTabValues({
      ...session, envelopeArgs: { ...signer, ...embedded, docFile: demo('World_Wide_Corp_salary.docx') },
    })),
  11: async ({ session, signer }, { accessCode }) =>
    made(await example('accessCodeAuthentication').accessCodeAuthentication({
      ...session, envelopeArgs: { ...signer, accessCode },
    })),
  12: ({ session }) => read(example('envelopeCustomFieldData').listCustomFields(session)),
  // The example has two pages: one deletes, and one restores to a folder that
  // the person names.
  13: async ({ session }, { folderName }) => {
    const { deleteEnvelope, getFolders, moveEnvelopeToFolder } = example('deleteRestoreEnvelope');
    if (!folderName) {
      return read(deleteEnvelope({ ...session, deleteFolderId: 'recyclebin' }));
    }
    const { folders } = await getFolders(session);
    const folderId = require('/source/lib/eSignature/getData').getFolderIdByName(folders, folderName);
    if (!folderId) {
      throw new Error(`the example finds no folder ${folderName}`);
    }
    return read(moveEnvelopeToFolder({ ...session, fromFolderId: 'recyclebin', folderId }));
  },
};

async function main([scenario, text]) {
  if (!Object.hasOwn(SCENARIOS, scenario)) {
    throw new Error(`no driver for scenario ${scenario}`);
  }
  const input = JSON.parse(text);
  const answer = await SCENARIOS[scenario](argsOf(input), input);
  return { envelopeId: input.envelopeId, ...answer };
}

main(process.argv.slice(2)).then(
  (answer) => console.log(JSON.stringify(answer)),
  (error) => {
    if (process.argv[2] === "groups") {
      console.log(JSON.stringify({ error: "signing group request failed" }));
      process.exitCode = 1;
      return;
    }
    const { status, data, body } = error.response ?? {};
    const said = status ? `: ${status} ${JSON.stringify(data ?? body)}` : '';
    console.log(JSON.stringify({ error: `${error.message}${said}` }));
    process.exitCode = 1;
  },
);
