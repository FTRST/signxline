"""Calls one of DocuSign's Python examples, as its own page would:

  driver <scenario> <json>

The input and the output are those of ../node/driver.js. The examples read a web
session and a form, so each call is inside a request that Flask makes up for
tests. Their pages themselves aren't used: each of them asks another site for a
list of all examples first.
"""

import base64
import importlib
import json
import sys
from urllib.parse import urlsplit

sys.path.insert(0, "/source")


def example(name):
    return importlib.import_module(f"app.eSignature.examples.{name}")


def plain(result):
    """The JSON of an SDK's object, as the SDK itself would send it.

    That gives the API's own names, and leaves out what the object doesn't have.
    """
    from docusign_esign import ApiClient

    return ApiClient().sanitize_for_serialization(result)


def made(result):
    return {"envelopeId": result["envelope_id"], "url": result.get("redirect_url")}


def read(controller):
    return {"data": plain(controller.worker(controller.get_args()))}


def phone(given):
    controller = example("eg020_phone_authentication").Eg020PhoneAuthenticationController
    controller.get_workflow({"account_id": given["account"], "base_path": given["basePath"],
                             "access_token": given["token"]})
    return sent_envelope(controller)


def delivery(controller):
    return {"envelopeId": controller.worker(controller.get_args())["envelope_id"]}


def sent_envelope(controller):
    return {"envelopeId": controller.worker(controller.get_args()).envelope_id}


def embedded(controller, given):
    args = controller.get_args()
    # The page would name itself.
    args["envelope_args"]["ds_return_url"] = given["returnUrl"]
    return made(controller.worker(args))


def sending(given):
    from app.ds_config import DS_CONFIG

    controller = example("eg011_embedded_sending").Eg011EmbeddedSendingController
    args = controller.get_args()
    args["ds_return_url"] = given["returnUrl"]
    return made(controller.worker(args, DS_CONFIG["doc_docx"], DS_CONFIG["doc_pdf"]))


def console(given):
    controller = example("eg012_embedded_console").Eg012EmbeddedConsoleController
    args = controller.get_args()
    args["ds_return_url"] = given["returnUrl"]
    return {"url": controller.worker(args)["redirect_url"]}


def via_email(_):
    from app.ds_config import DS_CONFIG
    from app.eSignature.views.eg002_signing_via_email import get_args

    worker = example("eg002_signing_via_email").Eg002SigningViaEmailController.worker
    return made(worker(get_args(), DS_CONFIG["doc_docx"], DS_CONFIG["doc_pdf"]))


def binary(_):
    controller = example("eg010_send_binary_docs").Eg010SendBinaryDocsController
    answer = controller.worker(controller.get_args())
    # The page's own condition.
    if not answer["status_code"] < 299:
        raise RuntimeError(f"the example got: {answer['status_code']} {json.dumps(answer['results'])}")
    return {"envelopeId": answer["results"]["envelopeId"]}


def download(_):
    controller = example("eg007_envelope_get_doc").Eg007EnvelopeGetDocController
    answer = controller.worker(controller.get_args())
    content = base64.b64encode(answer["data"]).decode("ascii")
    return {"data": {"mimetype": answer["mimetype"], "docName": answer["doc_name"], "base64": content}}


def access_code(_):
    controller = example("eg019_access_code_authentication").Eg019AccessCodeAuthenticationController
    return {"envelopeId": controller.worker(controller.get_args()).envelope_id}


def delete_or_restore(given):
    """The example has two pages: one deletes, and one restores to a folder that the person names."""
    from app.eSignature.utils import get_folder_id_by_name
    from app.eSignature.views.eg045_delete_restore_envelope import delete_folder_id

    controller = example("eg045_delete_restore_envelope").Eg045DeleteRestoreEnvelopeController
    args = {
        "account_id": given["account"],
        "base_path": given["basePath"],
        "access_token": given["token"],
        "envelope_id": given["envelopeId"],
    }
    name = given.get("folderName")
    if not name:
        return {"data": plain(controller.delete_envelope({**args, "delete_folder_id": delete_folder_id}))}
    args["from_folder_id"] = delete_folder_id
    folder_id = get_folder_id_by_name(controller.get_folders(args).folders, name)
    if folder_id is None:
        raise RuntimeError(f"the example finds no folder {name}")
    return {"data": plain(controller.move_envelope_to_folder({**args, "folder_id": folder_id}))}


def workflow(number, module, name):
    def run(given):
        from app.ds_config import DS_CONFIG

        controller = getattr(example(module), name)
        if number in (18, 19):
            args = importlib.import_module(f"app.eSignature.views.{module}").get_args()
        elif number == 20:
            return embedded(controller, given)
        else:
            args = controller.get_args()
        docs = [DS_CONFIG["doc_docx"], DS_CONFIG["doc_pdf"]] if number == 21 else []
        result = controller.worker(args, *docs)
        if number == 14:
            return {"data": plain(result)}
        if number == 15:
            return {"envelopeId": result["paused_envelope_id"]}
        return made(result)
    return run


def workflow_form(given):
    fields = {"resume_date": given["date"], "delay": "12"}
    for key in ("name", "email"):
        first, second = given["signer"][key], given["second"][key]
        fields[f"signer1_{key}"] = fields[f"signer_{key}_1"] = first
        fields[f"signer2_{key}"] = fields[f"signer_{key}_2"] = second
        fields[f"signer_{key}2"] = fields[f"signer_2a_{key}"] = second
        fields[f"signer_2b_{key}"] = given["alternate"][key]
        fields[f"cc_{key}_1"] = given["copy"][key]
        fields[f"cc_{key}_2"] = given["copy2"][key]
    return fields


def settings(given):
    """Not an example: signxline's own check of the SDK."""
    from docusign_esign import AccountsApi, AccountSettingsInformation, ApiClient

    client = ApiClient()
    client.host = given["basePath"]
    client.set_default_header("Authorization", f"Bearer {given['token']}")
    accounts, account = AccountsApi(client), given["account"]
    before = accounts.list_settings(account)
    accounts.update_settings(account, account_settings_information=before)
    change = AccountSettingsInformation(sign_date_format=given["signDateFormat"])
    accounts.update_settings(account, account_settings_information=change)
    return {"data": {"before": plain(before), "after": plain(accounts.list_settings(account))}}


def change_setting(_):
    controller = example("eg026_permissions_change_single_setting").Eg026PermissionsChangeSingleSettingController
    profile, changes = controller.worker(controller.get_args())
    return {"data": plain(profile), "changes": changes}


def delete_profile(_):
    controller = example("eg027_permissions_delete").Eg027PermissionsDeleteController
    controller.worker(controller.get_args())
    return {"data": {}}


def shared(given):
    from docusign_esign import ApiException

    controller = example("eg043_shared_access").Eg043SharedAccessController
    args = dict(account_id=given["account"], access_token=given["token"], base_path=given["basePath"])
    if given["step"] == "invite":
        args.update(user_name=given["userName"], email=given["email"], activation=given["accessCode"])
        return {"data": plain(controller.create_agent(args))}
    args["user_id"] = given["userId"]
    if given["step"] == "list":
        return {"data": plain(controller.get_envelopes(args))}
    args["agent_user_id"] = given["agentUserId"]
    try:
        return {"data": plain(controller.create_authorization(args)) or {}}
    except ApiException as error:
        code = json.loads(error.body)["errorCode"]
        if code != "USER_NOT_FOUND":
            raise
        return {"data": {"status": error.status, "errorCode": code}}


def create_template(_):
    controller = example("eg008_create_template").Eg008CreateTemplateController
    result = controller.worker(controller.get_args())
    return {"data": {"templateId": result["template_id"], "templateName": result["template_name"],
                     "createdNewTemplate": result["created_new_template"]}}


def use_template(_):
    controller = example("eg009_use_template").Eg009UseTemplateController
    return made(controller.worker(controller.get_args()))


def responsive(given):
    from docusign_esign import ApiException

    try:
        return embedded(example("eg038_responsive_signing").Eg038ResponsiveSigning, given)
    except ApiException as error:
        return {"data": json.loads(error.body)}


SCENARIOS = {
    "29": create_template,
    "30": use_template,
    "31": lambda given: embedded(example("eg013_add_doc_to_template").Eg013AddDocToTemplateController, given),
    "32": lambda given: embedded(example("eg017_set_template_tab_values").Eg017SetTemplateTabValuesController, given),
    "33": responsive,
    "37": phone,
    "38": lambda _: delivery(example("eg037_sms_delivery").Eg037SMSDeliveryController),
    "39": lambda _: delivery(example("eg046_multiple_delivery").Eg046MultipleDeliveryController),
    "34": lambda _: read(example("eg028_brand_creating").Eg028BrandCreatingController),
    "35": lambda _: sent_envelope(example("eg029_brands_apply_to_envelope").Eg029BrandsApplyToEnvelopeController),
    "36": lambda _: sent_envelope(example("eg030_brands_apply_to_template").Eg030BrandsApplyToTemplateController),
    "24": lambda _: read(example("eg024_permissions_creating").Eg024PermissionsCreatingController),
    "25": lambda _: read(example("eg025_permissions_set_user_group").Eg025PermissionsSetUserGroupController),
    "26": change_setting,
    "27": delete_profile,
    "28": shared,
    "22": sending,
    "23": console,
    "settings": settings,
    "14": workflow(14, "eg031_bulk_send", "Eg031BulkSendController"),
    "15": workflow(15, "eg032_pause_signature_workflow", "Eg032PauseSignatureWorkflowController"),
    "16": workflow(16, "eg033_unpause_signature_workflow", "Eg033UnpauseSignatureWorkflowController"),
    "17": workflow(17, "eg034_use_conditional_recipients", "Eg034UseConditionalRecipientsController"),
    "18": workflow(18, "eg035_scheduled_sending", "Eg035ScheduledSendingController"),
    "19": workflow(19, "eg036_delayed_routing", "Eg036DelayedRoutingController"),
    "20": workflow(20, "eg039_in_person_signer", "Eg039InPersonSigner"),
    "21": workflow(21, "eg040_document_visibility", "Eg040DocumentVisibility"),
    "1": lambda given: embedded(example("eg001_embedded_signing").Eg001EmbeddedSigningController, given),
    "2": via_email,
    "3": binary,
    "4": lambda _: read(example("eg003_list_envelopes").Eg003ListEnvelopesController),
    "5": lambda _: read(example("eg004_envelope_info").Eg004EnvelopeInfoController),
    "6": lambda _: read(example("eg005_envelope_recipients").Eg005EnvelopeRecipientsController),
    "7": lambda _: read(example("eg006_envelope_docs").Eg006EnvelopeDocsController),
    "8": download,
    # The example spells it like this.
    "9": lambda _: read(example("eg015_envelope_tab_data").Eg015EnvelopeTabDateController),
    "10": lambda given: embedded(example("eg016_set_tab_values").Eg016SetTabValuesController, given),
    "11": access_code,
    "12": lambda _: read(example("eg018_envelope_custom_field_data").Eg018EnvelopeCustomFieldDataController),
    "13": delete_or_restore,
}


def fill(session, given):
    """What the pages before have kept."""
    session["ds_account_id"] = given["account"]
    session["ds_base_path"] = given["basePath"]
    session["ds_access_token"] = given["token"]
    if "envelopeId" in given:
        session["envelope_id"] = given["envelopeId"]
    if "templateId" in given:
        session["template_id"] = given["templateId"]
    if "documents" in given:
        documents = [
            {"document_id": item["documentId"], "name": item["name"], "type": item["type"]}
            for item in given["documents"]
        ]
        session["envelope_documents"] = {"envelope_id": given["envelopeId"], "documents": documents}


def main(scenario, text):
    if scenario not in SCENARIOS:
        raise RuntimeError(f"no driver for scenario {scenario}")
    given = json.loads(text)
    form = {
        "brand_name": given.get("brandName"),
        "default_language": given.get("defaultBrandLanguage"),
        "brand": given.get("brandId"),
        "signer_email": given["signer"]["email"],
        "signer_name": given["signer"]["name"],
        "cc_email": given["copy"]["email"],
        "cc_name": given["copy"]["name"],
        "accessCode": given.get("accessCode"),
        "document_id": given.get("documentId"),
    }
    if scenario in ("37", "38"):
        form.update(country_code="1", phone_number=given["phoneNumber"])
    if scenario == "39":
        form.update(signer_country_code="1", signer_phone_number=given["phoneNumber"])
    if scenario in ("38", "39"):
        form.update(cc_country_code="1", cc_phone_number=given["ccPhoneNumber"], delivery_method="SMS")
    if scenario in ("22", "23"):
        form["starting_view"] = given["startingView"]
    elif scenario in ("24", "25", "26", "27", "28"):
        form.update(permission_profile_name=given.get("profileName"),
                    permission_profile=given.get("profileId"), group=given.get("groupId"))
    elif scenario == "31":
        form.update(item="Avocados", quantity="20")
    elif scenario.isdigit() and 14 <= int(scenario) <= 21:
        form.update(workflow_form(given))
    from app import app
    from flask import session

    site = urlsplit(given["returnUrl"])
    form = {name: value for name, value in form.items() if value is not None}
    with app.test_request_context(base_url=f"{site.scheme}://{site.netloc}", method="POST", data=form):
        fill(session, given)
        if scenario == "16":
            session["paused_envelope_id"] = given["envelopeId"]
        if scenario == "20":
            session["ds_user_email"] = given["host"]["email"]
            session["ds_user_name"] = given["host"]["name"]
        answer = {"envelopeId": given.get("envelopeId"), **SCENARIOS[scenario](given)}
    return {name: value for name, value in answer.items() if value is not None}


def tell(error):
    if not hasattr(error, "body"):
        return str(error) if type(error) is RuntimeError else f"{type(error).__name__}: {error}"
    # The SDK's, whose own text has all the headers of the answer.
    body = error.body.decode("utf-8", "replace") if isinstance(error.body, bytes) else error.body
    return f"{error.reason}: {error.status} {body}"


if __name__ == "__main__":
    try:
        said = main(*sys.argv[1:])
    except Exception as error:
        print(json.dumps({"error": tell(error)}))
        sys.exit(1)
    print(json.dumps(said))
