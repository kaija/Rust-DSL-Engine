//! 讓每個執行緒各用一份 descriptor 解碼。

use std::{
    collections::HashSet,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use prost_reflect::{DescriptorError, DescriptorPool, FileDescriptor};

use crate::schema::Schema;

/// 解碼用的 `DescriptorPool`。
///
/// prost-reflect 每解碼一個欄位都會複製 descriptor，也就是改動整個 `DescriptorPool` 共用的引用
/// 計數。所有執行緒共用一份時會互相等待，所以各用一份內容相同的。
pub(crate) struct DecodePools {
    original: DescriptorPool,
    /// root type 需要的 proto 檔，被引用的排在前面
    files: Vec<Vec<u8>>,
    /// 用到時才建立。執行緒比這裡多時，會有幾個共用同一份；空的代表都用 `original`
    copies: Vec<OnceLock<DescriptorPool>>,
}

impl DecodePools {
    /// `count` 是最多建立幾份。
    pub(super) fn new(original: DescriptorPool, schema: &Schema, count: usize) -> Self {
        let mut files = Vec::new();
        let mut copies = Vec::new();
        if !needs_whole_pool(&original, schema) {
            let mut seen = HashSet::new();
            for root in schema.roots().filter_map(|root| original.get_message_by_name(root)) {
                add_with_dependencies(&root.parent_file(), &mut seen, &mut files);
            }
            copies.resize_with(count, OnceLock::new);
        }
        Self { original, files, copies }
    }

    /// 目前執行緒使用的一份。
    pub(super) fn current(&self) -> &DescriptorPool {
        self.pick(thread_number())
    }

    fn pick(&self, thread: usize) -> &DescriptorPool {
        match thread.checked_rem(self.copies.len()) {
            // 內容來自已經建立成功的 descriptor，不會失敗；萬一失敗，共用原本的也只是比較慢
            Some(index) => self.copies[index]
                .get_or_init(|| self.copy().unwrap_or_else(|_| self.original.clone())),
            None => &self.original,
        }
    }

    fn copy(&self) -> Result<DescriptorPool, DescriptorError> {
        let mut pool = DescriptorPool::new();
        for file in &self.files {
            pool.decode_file_descriptor_proto(file.as_slice())?;
        }
        Ok(pool)
    }
}

/// 只留下一部分 proto 檔會不會改變結果。
///
/// `Any` 轉成 JSON 時可能用到任何型別；extension 可以定義在沒有被引用的檔案裡。
fn needs_whole_pool(pool: &DescriptorPool, schema: &Schema) -> bool {
    let is_used = |name: &str| schema.message(name).is_some();
    is_used("google.protobuf.Any")
        || pool.all_extensions().any(|field| is_used(field.containing_message().full_name()))
}

fn add_with_dependencies(
    file: &FileDescriptor,
    seen: &mut HashSet<String>,
    files: &mut Vec<Vec<u8>>,
) {
    if seen.insert(file.name().to_owned()) {
        for dependency in file.dependencies() {
            add_with_dependencies(&dependency, seen, files);
        }
        files.push(file.encode_to_vec());
    }
}

/// 依第一次解碼的順序編號，同時在執行的執行緒才會平均分到不同的 descriptor。
fn thread_number() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local!(static NUMBER: usize = NEXT.fetch_add(1, Ordering::Relaxed));
    NUMBER.with(|number| *number)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::thread;

    use prost_reflect::{
        DynamicMessage,
        prost_types::{
            DescriptorProto, FieldDescriptorProto, FileDescriptorProto, FileDescriptorSet,
            field_descriptor_proto::{Label, Type},
        },
    };

    use super::*;

    fn field(name: &str, number: i32, message: Option<&str>) -> FieldDescriptorProto {
        FieldDescriptorProto {
            name: Some(name.into()),
            number: Some(number),
            label: Some(Label::Optional as i32),
            r#type: Some(if message.is_some() { Type::Message } else { Type::String } as i32),
            type_name: message.map(Into::into),
            ..FieldDescriptorProto::default()
        }
    }

    /// 檔名就是 package 名稱，內含一個 message `M`。
    fn file(
        name: &str,
        imports: &[&str],
        fields: Vec<FieldDescriptorProto>,
    ) -> FileDescriptorProto {
        let message = DescriptorProto {
            name: Some("M".into()),
            field: fields,
            extension_range: vec![prost_reflect::prost_types::descriptor_proto::ExtensionRange {
                start: Some(100),
                end: Some(200),
                options: None,
            }],
            ..DescriptorProto::default()
        };
        FileDescriptorProto {
            name: Some(name.into()),
            package: Some(name.into()),
            dependency: imports.iter().map(|&import| import.into()).collect(),
            message_type: vec![message],
            ..FileDescriptorProto::default()
        }
    }

    fn pools(files: Vec<FileDescriptorProto>, count: usize) -> DecodePools {
        let mut pool = DescriptorPool::global();
        pool.add_file_descriptor_set(FileDescriptorSet { file: files }).unwrap();
        let schema = Schema::from_descriptor_pool(pool.clone(), &["root.M"]).unwrap();
        DecodePools::new(pool, &schema, count)
    }

    /// `root` 引用 `child` 與 `leaf`，`child` 也引用 `leaf`；`other` 沒有被引用。
    fn chain() -> Vec<FileDescriptorProto> {
        vec![
            file("other", &["root"], vec![field("root", 1, Some(".root.M"))]),
            file("root", &["child", "leaf"], vec![field("child", 1, Some(".child.M"))]),
            file("child", &["leaf"], vec![field("leaf", 1, Some(".leaf.M"))]),
            file("leaf", &[], vec![field("text", 1, None)]),
        ]
    }

    #[test]
    fn threads_use_separate_copies() {
        let pools = pools(chain(), 3);
        let [first, second, third] = [0, 1, 2].map(|thread| pools.pick(thread));
        assert!(first != second && second != third && first != third);
        assert!([first, second, third].iter().all(|&pool| pool != &pools.original));
        // 執行緒比較多時輪流共用，同一個執行緒每次都用同一份
        assert_eq!((pools.pick(3), pools.pick(4)), (first, second));
        assert_eq!(pools.current(), pools.current());

        let numbers: HashSet<_> = thread::scope(|scope| {
            let threads: Vec<_> = (0..8).map(|_| scope.spawn(thread_number)).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        assert_eq!(numbers.len(), 8);
        assert_eq!(thread_number(), thread_number());
    }

    #[test]
    fn copies_contain_only_what_the_roots_need() {
        let pools = pools(chain(), 1);
        let names: Vec<_> = pools.pick(0).files().map(|file| file.name().to_owned()).collect();
        assert_eq!(names, ["leaf", "child", "root"]);
        assert_eq!(pools.files.len(), names.len());

        // 內容是 child.leaf.text = "hi"
        let bytes = b"\x0a\x06\x0a\x04\x0a\x02hi";
        let text = |pool: &DescriptorPool| {
            let root = pool.get_message_by_name("root.M").unwrap();
            DynamicMessage::decode(root, bytes.as_slice()).unwrap().to_string()
        };
        assert_eq!(text(pools.pick(0)), text(&pools.original));
        assert!(text(pools.pick(0)).contains("hi"));
    }

    #[test]
    fn any_and_extensions_use_the_original() {
        let mut with_any = chain();
        with_any[3].dependency.push("google/protobuf/any.proto".into());
        with_any[3].message_type[0].field.push(field("any", 2, Some(".google.protobuf.Any")));

        // 定義在沒有被引用的 `other`
        let extension = |extendee: &str| {
            let mut files = chain();
            files[0].dependency = vec!["root".into(), "leaf".into()];
            files[0].extension = vec![FieldDescriptorProto {
                extendee: Some(extendee.into()),
                ..field("extra", 100, None)
            }];
            files
        };
        for files in [with_any, extension(".root.M"), extension(".leaf.M")] {
            let pools = pools(files, 2);
            assert_eq!([pools.pick(0), pools.pick(1)], [&pools.original; 2]);
        }
        // 擴充的是沒有用到的型別，不影響
        let pools = pools(extension(".other.M"), 2);
        assert_ne!(pools.pick(0), &pools.original);
    }
}
