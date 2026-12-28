use super::*;
fn valid() -> Value {
    json!({"event":"a".repeat(64),"classId":"7A","corrections":[{
        "courseId":"math","assessmentId":"test","attemptId":"attempt","studentId":"child","parentVisible":true
    }]})
}
#[test]
fn rejects_forgery_and_bad_ids() {
    let mut value = valid();
    assert!(serde_json::from_value::<Batch>(value.clone())
        .unwrap()
        .valid());
    value["corrections"][0]["courseId"] = json!("x&assessment=another");
    assert!(!serde_json::from_value::<Batch>(value).unwrap().valid());
    let mut value = valid();
    value["corrections"][0]["recipientId"] = json!("parent:other");
    assert!(serde_json::from_value::<Batch>(value).is_err());
    let mut value = valid();
    let duplicate = value["corrections"][0].clone();
    value["corrections"].as_array_mut().unwrap().push(duplicate);
    assert!(!serde_json::from_value::<Batch>(value).unwrap().valid());
}
#[test]
fn opens_exact_result_without_scores_or_names() {
    let target = serde_json::from_value::<Batch>(valid())
        .unwrap()
        .corrections
        .remove(0);
    let mut job = Delivery {
        target,
        recipient: "student:one".into(),
    };
    let payload = job.payload("7A", "T", "id");
    assert_eq!(
        payload["url"],
        "/quiz?class_id=7A&course=math&assessment=test&attempt=attempt"
    );
    assert_eq!(payload.as_object().unwrap().len(), 5);
    assert_eq!(payload["title"], "Nilai diperbarui");
    job.recipient = "parent:two".into();
    let payload = job.payload("7A", "T", "en");
    assert_eq!(
        payload["url"],
        "/parent#tab=growth&student_id=child&course=math&assessment=test&attempt=attempt"
    );
    assert_eq!(payload["title"], "Grade updated");
}

#[test]
fn only_targeted_and_willing_readers_get_valid_destinations() {
    let mut batch = serde_json::from_value::<Batch>(valid()).unwrap();
    let reader = |name: &str, notify: bool| Recipient {
        id: name.into(),
        user: None,
        locale: "en".into(),
        notify,
    };
    let by_child = HashMap::from([
        (
            "child".to_string(),
            vec![
                reader("parent:yes", true),
                reader("parent:no", false),
                reader("student:yes", true),
            ],
        ),
        ("another".to_string(), vec![reader("parent:wrong", true)]),
    ]);
    let (jobs, skipped) = deliveries(&batch, &by_child, false).unwrap();
    assert_eq!((jobs.len(), skipped), (2, 1));
    assert!(jobs.iter().all(|j| j.contains(":yes")));
    assert_eq!(deliveries(&batch, &by_child, true).unwrap(), (vec![], 3));
    let mut other = batch.corrections[0].clone();
    other.attempt_id = "other".into();
    batch.corrections.push(other);
    // Each corrected attempt opens its own released result.
    assert_eq!(deliveries(&batch, &by_child, false).unwrap().0.len(), 4);
    for c in &mut batch.corrections {
        c.parent_visible = false;
    }
    let (jobs, skipped) = deliveries(&batch, &by_child, false).unwrap();
    assert_eq!((jobs.len(), skipped), (2, 0));
    assert!(jobs.iter().all(|j| j.contains("student:yes")));
}
