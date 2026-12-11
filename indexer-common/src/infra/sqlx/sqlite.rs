// This file is part of midnight-indexer.
// Copyright (C) Midnight Foundation
// SPDX-License-Identifier: Apache-2.0
// Licensed under the Apache License, Version 2.0 (the "License");
// You may not use this file except in compliance with the License.
// You may obtain a copy of the License at
// http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use crate::{
    domain::{
        ByteArray, ByteVec, SerializedContractStateKey, SerializedZswapStateKey,
        bridge::BridgeRecipient,
    },
    infra::sqlx::U128BeBytes,
};
use sqlx::{
    Database, Decode, Encode, Sqlite, Type,
    encode::IsNull,
    error::BoxDynError,
    sqlite::{SqliteTypeInfo, SqliteValueRef},
};

/// Implements `Type`, `Encode` and `Decode` for a newtype around `$inner`, as
/// `#[sqlx(transparent)]` would, except that encoding an owned value moves `$inner` into the query
/// arguments. The derived `Encode` has only `encode_by_ref`, so an owned value would be cloned;
/// for bytes that is a copy of every bound blob.
macro_rules! newtype {
    ($($ty:ty => $inner:ty),* $(,)?) => {$(
        impl Type<Sqlite> for $ty {
            fn type_info() -> SqliteTypeInfo {
                <$inner as Type<Sqlite>>::type_info()
            }

            fn compatible(ty: &SqliteTypeInfo) -> bool {
                <$inner as Type<Sqlite>>::compatible(ty)
            }
        }

        impl<'q> Encode<'q, Sqlite> for $ty {
            fn encode(
                self,
                buf: &mut <Sqlite as Database>::ArgumentBuffer<'q>,
            ) -> Result<IsNull, BoxDynError> {
                <$inner as Encode<'q, Sqlite>>::encode(self.0, buf)
            }

            fn encode_by_ref(
                &self,
                buf: &mut <Sqlite as Database>::ArgumentBuffer<'q>,
            ) -> Result<IsNull, BoxDynError> {
                <$inner as Encode<'q, Sqlite>>::encode_by_ref(&self.0, buf)
            }
        }

        impl<'r> Decode<'r, Sqlite> for $ty {
            fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
                <$inner as Decode<'r, Sqlite>>::decode(value).map(Self)
            }
        }
    )*};
}

newtype! {
    BridgeRecipient => ByteVec,
    ByteVec => Vec<u8>,
    SerializedContractStateKey => ByteVec,
    SerializedZswapStateKey => ByteVec,
}

impl<const N: usize> Type<Sqlite> for ByteArray<N> {
    fn type_info() -> SqliteTypeInfo {
        <&[u8] as Type<Sqlite>>::type_info()
    }
}

/// The array is copied into an owned blob, which is then moved into the query arguments: one copy,
/// as for a bound `&[u8]`, which sqlx copies before executing.
impl<'q, const N: usize> Encode<'q, Sqlite> for ByteArray<N> {
    fn encode_by_ref(
        &self,
        buf: &mut <Sqlite as Database>::ArgumentBuffer<'q>,
    ) -> Result<IsNull, BoxDynError> {
        <Vec<u8> as Encode<'q, Sqlite>>::encode(self.0.to_vec(), buf)
    }
}

impl<'r, const N: usize> Decode<'r, Sqlite> for ByteArray<N> {
    fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
        <&[u8] as Decode<'r, Sqlite>>::decode(value)
            .and_then(|bytes| ByteArray::try_from(bytes).map_err(|error| error.into()))
    }
}

impl Type<Sqlite> for U128BeBytes {
    fn type_info() -> <Sqlite as Database>::TypeInfo {
        <&[u8] as Type<Sqlite>>::type_info()
    }
}

impl<'r> Decode<'r, Sqlite> for U128BeBytes {
    fn decode(value: <Sqlite as Database>::ValueRef<'r>) -> Result<Self, BoxDynError> {
        let bytes = <&[u8] as Decode<Sqlite>>::decode(value)?;
        let bytes = bytes
            .try_into()
            .map_err(|_| format!("expected 16 bytes, but was {}", bytes.len()))?;
        Ok(Self(bytes))
    }
}

impl<'q> Encode<'q, Sqlite> for U128BeBytes {
    fn encode_by_ref(
        &self,
        buf: &mut <Sqlite as Database>::ArgumentBuffer<'q>,
    ) -> Result<IsNull, BoxDynError> {
        let bytes = Box::from(self.0);
        <Box<[u8]> as Encode<'q, Sqlite>>::encode(bytes, buf)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        domain::ByteVec,
        infra::{
            pool::sqlite::{Config, SqlitePool},
            sqlx::U128BeBytes,
        },
    };
    use anyhow::Context;
    use sqlx::FromRow;
    use std::error::Error as StdError;

    #[tokio::test]
    async fn test_pool() -> Result<(), Box<dyn StdError>> {
        let pool = SqlitePool::new(Config::default())
            .await
            .context("create pool")?;

        sqlx::query("CREATE TABLE test (id BYTEA PRIMARY KEY)")
            .execute(&*pool)
            .await
            .context("create table")?;

        sqlx::query("INSERT INTO test (id) VALUES ($1)")
            .bind(U128BeBytes::from(42))
            .execute(&*pool)
            .await
            .context("insert into test table")?;

        let test = sqlx::query_as::<_, Test>("SELECT * FROM test LIMIT 1")
            .fetch_one(&*pool)
            .await
            .context("query test table")?;
        assert_eq!(test.id, 42);

        Ok(())
    }

    #[derive(Debug, FromRow)]
    struct Test {
        #[sqlx(try_from = "U128BeBytes")]
        id: u128,
    }

    /// An owned `ByteVec` is moved into the query arguments, its buffer reused; a borrowed one is
    /// copied, as it must stay intact.
    #[test]
    fn owned_byte_vec_encodes_without_a_copy() {
        use sqlx::{Encode, Sqlite, encode::IsNull, sqlite::SqliteArgumentValue};
        use std::borrow::Cow;

        let bytes = ByteVec::from(vec![1, 2, 3]);
        let pointer = bytes.0.as_ptr();
        let mut buf = vec![];
        assert!(matches!(
            Encode::<Sqlite>::encode_by_ref(&bytes, &mut buf),
            Ok(IsNull::No)
        ));
        assert!(matches!(
            Encode::<Sqlite>::encode(bytes, &mut buf),
            Ok(IsNull::No)
        ));

        let [
            SqliteArgumentValue::Blob(Cow::Owned(borrowed)),
            SqliteArgumentValue::Blob(Cow::Owned(moved)),
        ] = buf.as_slice()
        else {
            panic!("expected two owned blobs: {buf:?}");
        };
        assert_eq!(borrowed, &[1, 2, 3]);
        assert_ne!(borrowed.as_ptr(), pointer, "borrowed: copied");
        assert_eq!(moved, &[1, 2, 3]);
        assert_eq!(moved.as_ptr(), pointer, "owned: moved, not copied");
    }

    /// The problem `newtype!` solves: the `#[sqlx(transparent)]` derive implements only
    /// `encode_by_ref`, so encoding an owned value clones its bytes. Should this fail, sqlx has fixed
    /// the derive and `newtype!` can go.
    #[test]
    fn derived_transparent_encodes_owned_with_a_copy() {
        use sqlx::{Encode, Sqlite, encode::IsNull, sqlite::SqliteArgumentValue};
        use std::borrow::Cow;

        #[derive(sqlx::Type)]
        #[sqlx(transparent)]
        struct Derived(Vec<u8>);

        let bytes = Derived(vec![1, 2, 3]);
        let pointer = bytes.0.as_ptr();
        let mut buf = vec![];
        assert!(matches!(
            Encode::<Sqlite>::encode(bytes, &mut buf),
            Ok(IsNull::No)
        ));

        let [SqliteArgumentValue::Blob(Cow::Owned(encoded))] = buf.as_slice() else {
            panic!("expected one owned blob: {buf:?}");
        };
        assert_eq!(encoded, &[1, 2, 3]);
        assert_ne!(encoded.as_ptr(), pointer, "owned: copied");
    }
}
